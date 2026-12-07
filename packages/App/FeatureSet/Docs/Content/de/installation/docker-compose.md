# Docker Compose

Betreiben Sie mit Docker Compose eine vollständige, kostenlose OneUptime-Instanz auf einem einzigen Linux-Server. Diese Seite führt Sie von einem frischen Server zu einer laufenden Instanz und behandelt danach HTTPS, die Absicherung für den Produktivbetrieb, Backups, Updates und das Entfernen. Um stattdessen am Code von OneUptime selbst zu arbeiten, siehe [Lokale Entwicklung](/docs/installation/local-development).

:::cards
- [OneUptime installieren](#oneuptime-installieren): Von einem frischen Server zu Ihrem ersten Konto in fünf Schritten.
- [HTTPS einrichten](#https-einrichten): OneUptime ein Zertifikat holen lassen oder einen eigenen Proxy davorschalten.
- [Checkliste für den Produktivbetrieb](#checkliste-für-den-produktivbetrieb): Was vor echtem Verkehr geklärt sein sollte.
- [OneUptime aktualisieren](#oneuptime-aktualisieren): Auf das neueste Release wechseln.
:::

## So funktioniert es

Docker Compose betreibt jeden Teil von OneUptime als Container auf Ihrem Server. Der gesamte Verkehr kommt über den Container `ingress` herein, der ihn an die `app` weiterleitet. Die App speichert ihre Daten in PostgreSQL, ClickHouse und Valkey. Eine mitgelieferte Sonde führt die Prüfungen Ihrer Monitore aus und meldet die Ergebnisse über den Ingress zurück.

```mermaid title="Die Bereitstellung mit Docker Compose"
flowchart TB
    Users["Nutzer und Agents"]
    Proxy["Ihr Reverse<br/>Proxy, optional"]
    Targets["Überwachte Websites"]
    subgraph Server["Ihr Server"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["Datenspeicher"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"ohne Proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
    Probe -->|Ergebnisse| Ingress
    Runner -->|Aufträge| App
    Probe -->|Prüfungen| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| Dienst | Image | Was er tut |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | Nimmt den gesamten Verkehr auf den Ports 80 und 443 an und leitet ihn an die App weiter. Liefert HTTPS aus, wenn OneUptime das Zertifikat verwaltet. |
| `app` | `oneuptime/app` | Das Dashboard, die API, Statusseiten, die Telemetrieaufnahme und die Hintergrund-Worker. |
| `probe-1` | `oneuptime/probe` | Eine globale Sonde, die die Prüfungen Ihrer Monitore ausführt. Sie nutzt das Netzwerk des Hosts. |
| `global-runner` | `oneuptime/runner` | Der mitgelieferte globale Runner, der die JavaScript-Schritte von Runbooks und die Codekorrekturen von OneUptime AI für jedes Projekt ausführt. |
| `postgres` | `postgres:17` | Konfiguration und Zustand: Monitore, Vorfälle, Benutzer. Gespeichert im Volume `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | Telemetrie: Logs, Metriken, Traces und Exceptions. Gespeichert im Volume `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Cache und Warteschlangen. Er speichert nichts auf der Festplatte, außer Sie setzen `VALKEY_APPEND_ONLY=yes`: Dann behält er wartende Jobs und angenommene Telemetrie über einen Neustart hinweg im Volume `valkey`. |

A new install runs `postgres:17`: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION` runs `postgres:15` until `npm run upgrade-postgres` moves it to PostgreSQL 17 and the `postgres-17` volume, as [Move PostgreSQL to a newer major version](#move-postgresql-to-a-newer-major-version) describes. The standalone quickstart runs `postgres:15`.

> [!NOTE]
> Der Dienst `valkey` betreibt [Valkey](https://valkey.io), den BSD-lizenzierten Fork von Redis 7.2, konfiguriert über die Einstellungen `VALKEY_*` in `config.env`. Jeder Server mit Redis-Protokoll funktioniert — richten Sie `VALKEY_HOST` auf ein verwaltetes Redis, wenn Sie das bevorzugen. Bis 13.0.0 hießen diese Einstellungen `REDIS_*`; die alten Namen werden weiterhin gelesen, der Container antwortet weiterhin auf den Hostnamen `redis`, und `npm run update` schreibt sie nicht um, sodass eine ältere `config.env` keine Änderungen braucht.

Für den Produktivbetrieb im großen Maßstab oder wenn Sie Hochverfügbarkeit brauchen, verwenden Sie stattdessen das [Helm-Chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) auf Kubernetes: Docker Compose betreibt jeden Dienst einmal auf einem einzigen Server. Siehe [OneUptime umziehen](/docs/installation/move), um eine Installation mit ihren Daten und ihren Schlüsseln zu übertragen.

## Anforderungen

Wählen Sie die Servergröße danach, was Sie darauf betreiben werden. Telemetrie (Logs, Metriken, Traces) bestimmt Arbeitsspeicher und Festplatte; siehe [Dimensionierung & Kapazitätsplanung](/docs/installation/sizing), sobald Sie Ihre Datenmengen kennen.

| | Empfohlen | Minimum für das Homelab |
| --- | --- | --- |
| **Arbeitsspeicher** | 16 GB | 8 GB |
| **CPU** | 8 Kerne | 4 Kerne |
| **Festplatte** | 400 GB | 20 GB |
| **System** | Ubuntu 22.04 oder ein anderes Linux auf Basis von Debian, Ubuntu oder RHEL | Dasselbe |
| **Architektur** | x86-64 (`amd64`) oder ARM (`arm64`) | Dasselbe |

Das Minimum für das Homelab eignet sich für die private und experimentelle Nutzung — manche betreiben OneUptime auf einem Raspberry Pi.

Docker legt die Datenbanken von OneUptime unter seinem Datenverzeichnis `/var/lib/docker` ab, auf dem Systemdatenträger, sofern Sie es nicht verlegen. Ist der große Datenträger des Servers ein anderer, lesen Sie vor dem ersten Start [Die Daten von OneUptime auf einen eigenen Datenträger legen](#die-daten-von-oneuptime-auf-einen-eigenen-datenträger-legen).

Außerdem brauchen Sie:

- **Docker** mit dem Plugin **Docker Compose v2** (der Befehl `docker compose`).
- **Git**, um OneUptime abzurufen.
- **Node.js und npm**, die die Skripte `npm start` und `npm run update` ausführen, die Docker Compose umschließen.
- **Ports 80, 443 and 4317** free on the server. The table below lists every port OneUptime uses on the host.

| Host-Port | Genutzt von | Einstellung | Wofür er dient |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | Das Dashboard, die API, die Telemetrieaufnahme und die Validierung durch Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS für Ihre Instanz, wenn OneUptime das Zertifikat verwaltet, und für Statusseiten und Dashboards auf eigenen Domains. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP over gRPC without TLS, from OpenTelemetry exporters and from your own proxy. Leave the setting empty to close it. See [Send OTLP over gRPC](#send-otlp-over-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Lässt `npm run backup` und `restore.sh` PostgreSQL vom Server selbst aus erreichen. Er ist nur auf `127.0.0.1` veröffentlicht. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | Der eigene Server der Sonde. Nichts außerhalb des Servers braucht ihn. |
| 5140, UDP and TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog from your network devices. See [Network Events](/docs/monitor/network-events). |
| 2055, 4739 and 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX and sFlow from your network devices. See [Network Traffic](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP traps. The probe has no privilege for a port below 1024, so on most servers it cannot open this one: set a port above 1024, such as `1162`, and send your devices' traps there. See [Network Device Monitor](/docs/monitor/network-device-monitor). |

`probe-1` uses the host's network, so it listens for syslog, flow records and SNMP traps on every address of the server. Let only your network devices reach those ports through your firewall. To close a receiver, set its setting to `false` in `config.env` and run `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (all three flow ports) or `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. A flow port set to `0` closes that port alone. The low-RAM overlay, `docker-compose.low-ram.yml`, keeps the syslog receiver and the flow collector off.

These ports do not have to be free. When another program holds one, that receiver stays off and the rest of OneUptime runs. The probe's log says which port it could not open, and `npm run doctor` names the setting that moves it.

Es gibt auch eine [Video-Anleitung](https://youtu.be/j1SWmMW2oL4) zur Installation.

## OneUptime installieren

Auf einem neuen Ubuntu-, Debian- oder RHEL-basierten Server kann ein einziger Befehl die folgenden Schritte für Sie ausführen. Er installiert Docker, Git und Node.js, wo sie fehlen, klont den Release-Branch in einen Ordner `oneuptime`, fragt nach der Adresse, die die Leute verwenden werden, und führt `npm start` aus:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

Außerdem fragt er nach der E-Mail-Adresse und dem Passwort des Administratorkontos und nach Ihrem Mailserver; jede dieser Fragen überspringen Sie mit der Eingabetaste. Sobald OneUptime läuft, führt er `npm run finish-setup` aus. Dieser Befehl prüft das Administratorkonto, HTTPS, E-Mail mit einer Test-E-Mail an den Administrator, die Sonde und die Backups und wartet einige Minuten auf das, was von selbst kommt, etwa das Zertifikat von Let's Encrypt. Am Ende steht eine Zusammenfassung, die für alles, was noch nicht erledigt ist, sagt, was zu tun ist. Führen Sie `npm run finish-setup` im Ordner `oneuptime` aus, um erneut zu prüfen.

Um ohne Rückfragen zu installieren, etwa aus cloud-init, geben Sie die Antworten als Umgebungsvariablen an. Die Kommentare am Anfang des Installationsprogramms führen sie alle auf. Dieser Befehl richtet HTTPS mit Let's Encrypt, das Administratorkonto und E-Mail ein und schaltet die Registrierung ab:

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

Auf einem Server mit systemd sorgt das Installationsprogramm außerdem dafür, dass Docker bei jedem Hochfahren startet (`systemctl enable docker`), sodass OneUptime nach einem Neustart wieder da ist.

So betreiben Sie OneUptime in Produktion: Das Installationsprogramm richtet die [vollständige Repository-Installation](#vollständige-repository-installation) unten ein, die `npm run update`, `npm run backup`, `npm run restore` und `npm run doctor` am Laufen halten. Der [eigenständige Schnellstart](#eigenständiger-schnellstart-ohne-klonen-ohne-nodejs) ist zum Ausprobieren von OneUptime gedacht.

### Eigenständiger Schnellstart (ohne Klonen, ohne Node.js)

Der Schnellstart führt OneUptime aus einer einzigen Datei aus, zum Ausprobieren: Für einen Server, auf den Sie sich verlassen, verwenden Sie das Installationsprogramm oben. Dem Schnellstart fehlen alle Werkzeuge der vollständigen Installation:

- `npm run update`, das neue Einstellungen ergänzt, geänderte Standardwerte setzt und anhält, bevor ein Update eine Hauptversion überspringt: [Den Schnellstart aktualisieren](#den-schnellstart-aktualisieren) lädt stattdessen die Datei erneut herunter.
- `npm run backup` und `npm run restore` sowie das, was Server-Einrichtung im Admin Dashboard von ihren Backups zeigt: [Den Schnellstart sichern](#den-schnellstart-sichern) erledigt das von Hand.
- `npm run doctor` und die Prüfungen, die `npm start` vor und nach dem Start von OneUptime ausführt: Der Schnellstart hat einen eigenen Doctor, siehe unten.
- Auf den Server zugeschnittene Speicherlimits: Bei weniger als 16 GB Arbeitsspeicher legen Sie sie selbst in `.env` fest, wie der Kopf der Datei zeigt.
- Die Low-RAM- und Scale-Overlays, das mitgelieferte ClamAV und die Append-only-Datei von Valkey (`VALKEY_APPEND_ONLY`).
- OTLP over gRPC on port 4317, which the full install opens: the quickstart opens it only while `.env` sets `ONEUPTIME_OTLP_GRPC_PORT`, as the file's header shows.
- A certificate authority of your own (`TRUSTED_CA_CERTIFICATES_FILE`): the quickstart mounts no such file.

Wenn Docker mit dem Compose-v2-Plugin bereits installiert ist und Sie OneUptime starten möchten, ohne das Repository zu klonen oder Node.js auf dem Host zu installieren, laden Sie die eigenständige Datei `compose.quickstart.yml` mit dem seccomp-Profil der Sonde daneben herunter und starten sie in diesem Ordner:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Beim ersten Start erzeugt `init-secrets` zufällige 256-Bit-Secrets in persistenten Docker-Volumes, sodass Neustarts sie automatisch wiederverwenden, und die ClickHouse-Konfiguration ist direkt in die Compose-Datei eingebettet. Die Sonde führt die Browser Ihrer synthetischen Monitore so abgeschottet aus wie in der vollständigen Installation, mit dem seccomp-Profil in `compose.quickstart.seccomp.json`: Behalten Sie die Datei im selben Ordner, sonst hält der Start an, bevor er etwas ändert.

Um einen eigenen `HOST`, HTTPS, Ports, E-Mail oder eigene Secrets festzulegen, legen Sie eine reguläre `.env`-Datei neben `compose.quickstart.yml` ab und führen `docker compose -f compose.quickstart.yml up -d` erneut aus. Jede Einstellung, die [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) für die App, den Ingress, die Sonde und den Runner hat, funktioniert dort, mit demselben Standardwert wie in der vollständigen Installation. Setzen Sie einen Wert, der ein `$` oder ein `#` enthält, in einfache Anführungszeichen, etwa `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: Ohne sie liest Compose das `$` als Beginn einer Variablen und das `#` als Beginn eines Kommentars.

Legen Sie dann das Admin-Konto mit dem Registrierungslink an, den die App in ihr Log schreibt, sobald sie läuft: Nur dieser Link, der das Einrichtungstoken des Servers enthält, kann das erste Konto anlegen. So finden Sie ihn:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Wenn etwas nicht funktioniert, führen Sie den Doctor des Schnellstarts neben `compose.quickstart.yml` aus. Er läuft auf dem eigenen Image von OneUptime, im Netzwerk des Schnellstarts, und braucht daher weder das Repository noch Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

It checks that PostgreSQL, Valkey and ClickHouse answer and that the app is ready, asks OneUptime what it sees of itself, as `npm run doctor` does, and lists what is wrong, worst first, each with its fix, then what is worth knowing but no fault, marked •, such as which products are switched off. It exits with `1` when something marked ✗ needs fixing, and takes `--json` and `--quiet` as `npm run doctor` does. It does not see the containers themselves, and says to run `docker compose -f compose.quickstart.yml ps` for them, unless you hand it the Docker socket, read-only, for that run:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

### Vollständige Repository-Installation

:::steps
### Den Release-Branch klonen

Der Branch `release` enthält die Dateien des neuesten Releases.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### config.env anlegen

Alle Einstellungen von OneUptime stehen in `config.env`. Beginnen Sie mit dem Beispiel:

```bash
cp config.example.env config.env
```

`config.env` wird jedes Passwort und jeden Schlüssel Ihrer Installation enthalten. `npm start` macht die Datei nur für Sie les- und schreibbar (Modus `600`), bevor es sie hineinschreibt, und warnt vor einer `config.env`, die andere Benutzer des Servers lesen können. Siehe [Geheimnisse in Ihrem Secret Store aufbewahren](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store).

`config.example.env` listet die Einstellungen auf, die die meisten Installationen ändern. Jede andere Einstellung, die der Server von OneUptime liest, funktioniert ebenfalls in `config.env`, etwa `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` für das Ratenlimit der Anmeldung: `npm start` gibt sie an OneUptime weiter, und eine Einstellung, die Sie nicht setzen, behält ihren Standardwert.

The [Settings Reference](/docs/self-hosted/settings-reference) lists every setting, with its default and the Helm chart's value that sets it.

`npm start` warnt vor einem Namen in `config.env`, den kein Teil von OneUptime liest, und nennt die Einstellung, die Sie vermutlich gemeint haben:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

Es ist nur eine Warnung: OneUptime startet. `npm run doctor` meldet dasselbe, mit der Lösung. Die Sonden und der Runner, die Docker Compose startet, nehmen ihre eigenen Einstellungen `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` und `GLOBAL_RUNNER_...`; um einem von ihnen eine weitere Einstellung zu geben, fügen Sie sie dem `environment` dieses Dienstes in einer `docker-compose.override.yml` hinzu.

### Den Hostnamen festlegen

Öffnen Sie `config.env` und setzen Sie `HOST` auf den Domainnamen oder die IP-Adresse, über die OneUptime erreicht werden soll, ohne `http://`. Behalten Sie `localhost` nur, um OneUptime auf Ihrem eigenen Rechner auszuprobieren. Eine IPv6-Adresse steht wie in einer Webadresse in eckigen Klammern, ein Port gegebenenfalls dahinter: `HOST=[2001:db8::1]:8080`.

```ini title="config.env"
HOST=oneuptime.example.com
```

### OneUptime starten

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
Ersetzen Sie die Platzhalter-Geheimnisse vor dem ersten Start selbst, wie [Zufällige Geheimnisse erzeugen](#zufällige-geheimnisse-erzeugen) zeigt: Nur `npm start` erledigt das für Sie.
:::

`npm start` prüft zuerst den Server: Docker, Arbeitsspeicher, Speicherplatz, die Ports, die OneUptime verwendet, und `HOST`. Bei allem, was OneUptime am Funktionieren hindern würde, hält es an und sagt, was zu ändern ist. Dann gibt es jedem Platzhalter-Geheimnis in `config.env` einen eigenen Zufallswert, startet OneUptime und wartet, bis jeder Teil antwortet. Der erste Start dauert einige Minuten, während Docker die Images herunterlädt und OneUptime seine Datenbanken anlegt. Es endet mit **OneUptime is up!** und der Adresse, die Sie öffnen.

### Das erste Konto anlegen

Öffnen Sie den Registrierungslink, den `npm start` nach **OneUptime is up!** ausgibt, etwa `http://localhost/accounts/register?setup=...`, und registrieren Sie sich. Das erste Konto einer neuen Instanz wird ihr Master-Admin, der das Admin Dashboard unter `/admin` öffnen kann. Nur ein Link, der das Einrichtungstoken des Servers enthält, `ONEUPTIME_SETUP_TOKEN` in `config.env`, kann dieses Konto anlegen: Eine Registrierung ohne das Token wird abgelehnt, sodass niemand, der Ihren Server zuerst findet, sich selbst zu seinem Admin machen kann. `npm run status-check` gibt den Link erneut aus. Sobald der Server ein Konto hat, wird das Token nicht mehr verwendet.

Um das Konto ohne Browser anzulegen, setzen Sie vor dem ersten Start `ONEUPTIME_FIRST_ADMIN_EMAIL` und `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 bis 100 Zeichen) in `config.env`: OneUptime legt das Konto beim Start an, und Sie können das Passwort danach aus `config.env` löschen. Das Installationsprogramm unter `https://oneuptime.com/install.sh` fragt danach.

Jeder, der die Seite erreicht, kann sich nach Ihnen registrieren. Um das zu verhindern, öffnen Sie das Admin Dashboard, gehen zu **Einstellungen > Authentifizierung** und schalten **Registrierung erlauben** aus. Personen, die Sie in ein Projekt einladen, können ihr Konto weiterhin anlegen. Damit die Registrierung vom ersten Start an aus ist, setzen Sie vorher `DISABLE_SIGNUP=true` in `config.env`: OneUptime liest es einmal, solange der Server neu ist, und danach entscheidet der Schalter.

Richten Sie den Server dann unter `/admin/setup` fertig ein, wo E-Mail, SMS und Anrufe eingerichtet und getestet werden: siehe [Den Server fertig einrichten](/docs/installation/self-hosting-guide#den-server-fertig-einrichten).
:::

### Zufällige Geheimnisse erzeugen

`config.example.env` liefert jedes Geheimnis als Platzhalter aus, der auf GitHub öffentlich ist. `npm start` gibt jedem einen eigenen Zufallswert, bevor es irgendetwas startet, und nennt die Einstellungen, die es ausgefüllt hat:

| Einstellung | Was sie schützt |
| --- | --- |
| `ONEUPTIME_SECRET` | Aufrufe zwischen den eigenen Diensten von OneUptime. |
| `ENCRYPTION_SECRET` | Die Geheimnisse, die OneUptime speichert, etwa Integrations-Tokens und SMTP-Passwörter, und die Anmelde-Tokens, die es ausstellt. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | Die drei Datenspeicher. |
| `REGISTER_PROBE_KEY` | Das Registrieren von Sonden bei Ihrer Instanz. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | Die globalen Sonden, die Docker Compose betreiben kann (`probe-1` läuft standardmäßig). |
| `GLOBAL_RUNNER_KEY` | Den mitgelieferten globalen Runner, der die JavaScript-Schritte und KI-Code-Korrekturen aller Projekte ausführt. |
| `ONEUPTIME_SETUP_TOKEN` | Das Anlegen des ersten Kontos eines neuen Servers, seines Admins: Nur ein Registrierungslink, der es enthält, kann das. Wird nicht mehr verwendet, sobald der Server ein Konto hat. |

> [!IMPORTANT]
> Behalten Sie die Geheimnisse, sobald OneUptime gestartet ist. PostgreSQL übernimmt sein Passwort nur, wenn es seine Datenbank anlegt, und wird `ENCRYPTION_SECRET` später allein geändert, ist jeder mit dem alten Schlüssel verschlüsselte Wert nicht mehr lesbar: Rotieren Sie es stattdessen mit `npm run rotate-encryption-secret`, das jeden gespeicherten Wert mit dem neuen Schlüssel neu verschlüsselt. Deshalb setzt `npm start` `DATABASE_PASSWORD` und `ENCRYPTION_SECRET` nur bei einer neuen Installation, bevor PostgreSQL seine Datenbank anlegt.

Mit der Docker CLI machen Sie `config.env` vor dem ersten Start nur für sich lesbar und ersetzen die Platzhalter selbst:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

Der letzte Befehl gibt `0` aus: Es ist kein Platzhalter mehr übrig. Die Schleife verwendet GNU `sed`, das jeder Linux-Server hat und das den Modus der Datei beibehält.

## HTTPS einrichten

OneUptime serves plain HTTP until you choose one of three ways to add HTTPS:

| | Let OneUptime get a certificate | Use your own certificate | Use your own reverse proxy |
| --- | --- | --- | --- |
| **TLS ends at** | OneUptime's `ingress`, with a free Let's Encrypt certificate it renews itself | OneUptime's `ingress`, with a certificate you give it: from your own certificate authority, a wildcard, or one you bought | Your proxy: Caddy, Nginx or a load balancer |
| **You need** | A public domain name pointing at the server, and ports 80 and 443 reachable from the internet | A certificate for your domain and its private key | A proxy, and a certificate for your domain |
| **Settings** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Status pages on custom domains** | Work with no extra setup | Free certificates with `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, or one you upload for each domain | Your proxy has to serve those domains too: see [Custom domains behind your own proxy](#custom-domains-behind-your-own-proxy) |

Wenn Sie Statusseiten oder Dashboards auf eigene Domains legen, ist es einfacher, OneUptime TLS übernehmen zu lassen: Der Ingress bestellt die Zertifikate dieser Domains selbst und liefert sie aus.

Mit `HTTP_PROTOCOL=https` erzeugt OneUptime HTTPS-Links, hält Anmelde-Cookies auf HTTPS und weist Browser an, Ihren `HOST` nur noch über HTTPS aufzurufen. Ein Browser hält sich ein Jahr lang daran, auf jedem Port dieses Namens. Soll `HOST` also irgendwann wieder über reines HTTP antworten, setzen Sie `HSTS_MAX_AGE_SECONDS=0` in `config.env` eine Weile vorher: Browser vergessen die Regel bei ihrem nächsten Besuch.

### OneUptime ein Zertifikat holen lassen

:::steps
#### Ihre Domain auf den Server zeigen lassen

Legen Sie für Ihre Domain einen DNS-Eintrag `A` (oder `AAAA` für IPv6) an, mit der öffentlichen IP-Adresse des Servers als Wert. Mit einem `AAAA`-Eintrag schalten Sie außerdem IPv6 für OneUptime ein: siehe [Besucheradressen](#besucheradressen).

#### Die Zertifikatsbereitstellung einschalten

Setzen Sie diese Werte in `config.env`:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` muss ein Domainname sein: OneUptime kann kein Zertifikat für eine IP-Adresse oder für `localhost` bekommen. `npm start` erzeugt `LETS_ENCRYPT_ACCOUNT_KEY` automatisch, wenn der Wert leer bleibt, und `LETS_ENCRYPT_NOTIFICATION_EMAIL` erhält Verlängerungshinweise von Let's Encrypt.

#### Mit den neuen Einstellungen neu starten

```bash
npm start
```

#### Ihre Instanz über HTTPS öffnen

Öffnen Sie `https://oneuptime.example.com`. OneUptime bestellt das Zertifikat beim Start und prüft es danach stündlich; es erneuert es, wenn weniger als 30 Tage übrig sind. Bis das erste Zertifikat eintrifft, meist innerhalb weniger Minuten, liefert der Ingress ein vorläufiges selbstsigniertes aus, und Ihr Browser warnt Sie.
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#oneuptime-ein-zertifikat-holen-lassen), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#trust-your-own-certificate-authority)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

For an ACME server that asks for an external account binding, set the key ID and the HMAC key it shows you, here ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only when it orders from Let's Encrypt. A certificate that lives less than 90 days, as step-ca's do (24 hours unless you change it), is renewed, and warned about by **OneUptime Health** and `npm run doctor`, in the same share of its life as a 90-day one: `HOST`'s is renewed in its last third, 8 hours before a 24-hour certificate expires.

#### Prove HOST's name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the **Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that holds `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

With Amazon Route 53, give the access key of an IAM user:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

On an EC2 instance, leave the access key empty to use the role of the instance's profile instead, and set the instance's metadata hop limit to 2, so that containers reach it. The IAM user or role needs these permissions:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime waits until Route 53 serves the record on all of its name servers before the ACME server checks it. When an order fails, **OneUptime Health** in the Admin Dashboard says why, as the DNS provider answered: a token or key it does not take, a missing permission, or no zone that holds `HOST`. A record OneUptime cannot remove after an order does no harm: the log names it, and you can remove it by hand.

### Use your own certificate

OneUptime's ingress serves `HOST` over HTTPS with a certificate you already have: one your own certificate authority issued, a wildcard certificate, or one you bought. No proxy goes in front, and nothing is ordered from Let's Encrypt.

:::steps
#### Put the certificate in the certs folder

Copy the certificate, followed by its chain, and its private key into the `certs` folder of the OneUptime folder, and keep the key to its owner:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Both files are in PEM form. The certificate file starts with `-----BEGIN CERTIFICATE-----`: your domain's certificate first, then the certificates of the authorities that issued it, as `fullchain.pem` holds them. The key file starts with `-----BEGIN PRIVATE KEY-----`, or a line like it, and has no passphrase, which the ingress cannot type: `openssl pkey -in key.pem -out key-without-passphrase.pem` writes it without one. A `.pfx` or `.p12` file gives both with `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` and `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git leaves your files in the `certs` folder alone.

#### Name the files in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

The certificate has to cover `HOST`: its name, or a wildcard such as `*.example.com`. Both paths start with `./certs/`: Docker Compose mounts that folder, read-only, in the ingress, and no other folder of this server. A `config.env` from before these settings does not have the lines: `npm run update` adds them.

#### Restart with the new settings

```bash
npm start
```

`npm start` checks the files first, as the ingress does. It stops when a file is missing, when the key is not the certificate's, when the certificate does not cover `HOST`, has expired or comes after its chain, and when `PROVISION_SSL=true` would order another certificate for `HOST` besides. It says what to change, and which certificate `HOST` is served with when nothing is wrong. `npm run doctor` says the same.

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. Your browser shows your certificate.
:::

To renew the certificate, copy the new files over the old ones, under the same names. The ingress reads them again every minute and serves the new certificate within a minute or two, with no restart. It serves only a pair that passes its checks: a renewed certificate with the old key, for example, is not served. The ingress then keeps the certificate it has and says why in its log, `docker compose logs ingress`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the certificate `HOST` is served with expires, and emails the server admins. It also says when the ingress serves its temporary certificate instead, which happens when it has never been able to serve yours, and where to look.

The [standalone quickstart](#eigenständiger-schnellstart-ohne-klonen-ohne-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

### Einen eigenen Reverse Proxy verwenden

Diese Schritte betreiben den Proxy auf demselben Server wie OneUptime. Läuft Ihr Proxy auf einem anderen Rechner, überspringen Sie den ersten Schritt, richten den Proxy auf Port 80 dieses Servers und lassen mit der Firewall Ihres Cloud-Anbieters nur den Proxy die Ports 80 und 443 erreichen: Ein Besucher, der OneUptime am Proxy vorbei erreicht, kann die Adresse wählen, nach der OneUptime ihn zählt.

:::steps
#### Den Ingress von den Ports 80 und 443 wegverlegen

Der Proxy braucht die Ports 80 und 443, also verlegen Sie den Ingress auf andere Ports, veröffentlicht nur auf der Loopback-Adresse `127.0.0.1` dieses Servers, damit Besucher OneUptime nur über Ihren Proxy erreichen:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

The last line keeps OTLP over gRPC on the loopback address too. [Through your own proxy](#through-your-own-proxy) passes it on from your proxy.

Die Sonde nutzt das Netzwerk des Hosts und erreicht OneUptime über `http://localhost`. `npm start` verlegt sie auf den neuen Port des Ingress, `http://localhost:8080`, und sagt das.

#### OneUptime mitteilen, dass es hinter einem Proxy steht

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` lässt die Links, die OneUptime erzeugt, HTTPS verwenden. `TRUSTED_PROXY_HOPS=2` zählt Ihren Proxy und den Ingress von OneUptime, sodass OneUptime für IP-Allowlists und Ratenbegrenzungen die echte Adresse des Besuchers liest. Zählen Sie für jeden weiteren Proxy, der etwas an `X-Forwarded-For` anhängt, etwa ein CDN oder einen Load Balancer, einen hinzu.

#### OneUptime auf den neuen Ports neu starten

```bash
npm start
```

`npm start` prüft OneUptime dort, wo der Ingress jetzt lauscht, `127.0.0.1:8080`, und endet mit **OneUptime is up!**

Nur dieser Server erreicht den Ingress jetzt. Der Ingress leitet Anfragen nach Hostnamen weiter: Nur `HOST` und `localhost` erreichen die gesamte Anwendung, und jeder andere Name, auch die Adresse `127.0.0.1`, wird als Domain einer Statusseite behandelt. Darum gibt Ihr Proxy `HOST` weiter, den Namen, den der Browser angefragt hat, die Sonde ruft `http://localhost:8080` auf, und die Prüfung, mit der `npm start` endet, verbindet sich wie `npm run doctor` mit `127.0.0.1:8080`, unter dem Hostnamen `localhost:8080`.

#### Den Proxy konfigurieren

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy holt und erneuert das Zertifikat selbst, leitet HTTP auf HTTPS um und reicht WebSocket-Verbindungen durch. Laden Sie Caddy nach einer Änderung der Datei neu, zum Beispiel mit `sudo systemctl reload caddy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Caddy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
Die Zertifikatspfade sind die, unter denen Certbot ein Let's-Encrypt-Zertifikat ablegt; verwenden Sie die Pfade Ihres eigenen Zertifikats, wenn es von woanders stammt. Prüfen Sie die Datei und laden Sie Nginx neu mit `sudo nginx -t && sudo systemctl reload nginx`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Nginx and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Run Traefik on this server as a service, or in a container with `network_mode: host`, so it reaches `127.0.0.1:8080`. Its static configuration names the entry points, a certificate resolver and a longer read timeout, and a file of dynamic configuration sends `HOST` to OneUptime:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik gets and renews the certificate itself, passes on the host name, sets `X-Forwarded-Proto` and `X-Forwarded-For` in place of any a visitor sends, and passes WebSocket connections and MCP streams through. From Traefik 3 on, it ends a request it has not read within 60 seconds, such as a long upload: `readTimeout` gives it the 300 seconds of OneUptime's own ingress. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Restart Traefik after you change its static configuration; it reads the dynamic file again by itself.

With Cloudflare's proxy in front of Traefik too, list Cloudflare's addresses under the entry point's `forwardedHeaders.trustedIPs`, so that Traefik keeps the visitor's address Cloudflare sends, and set `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik and the ingress.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Traefik and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy reads the certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Keep the `global` section of `/etc/haproxy/haproxy.cfg`, and put these sections after it, in place of the rest:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :80
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
HAProxy passes on the host name as the browser sent it, `option forwardfor` adds the visitor's address to `X-Forwarded-For`, and `timeout tunnel` keeps WebSocket connections open while they are quiet. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts HAProxy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
On Debian and Ubuntu, turn on the modules the site needs:

```bash
sudo a2enmod ssl proxy proxy_http proxy_wstunnel headers rewrite
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:8080/$1 [P,L]

    # MCP clients keep a stream open.
    ProxyPass        /mcp http://127.0.0.1:8080/mcp flushpackets=on
    ProxyPassReverse /mcp http://127.0.0.1:8080/mcp

    ProxyPass        / http://127.0.0.1:8080/
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache adds the visitor's address to `X-Forwarded-For` itself. The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Turn the site on and reload Apache with `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Apache and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare ends TLS at its edge, and `cloudflared` on this server brings each request to the ingress, so no port of this server has to be open to the internet. Create the tunnel with `cloudflared tunnel create oneuptime`, which writes its credentials file, and point `HOST` at it with `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Then move the credentials file to `/etc/cloudflared`, and send `HOST` to the ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Run `cloudflared` on this server as a service, or in a container with `network_mode: host`, so it reaches `localhost:8080`, and restart it after you change the file. In a tunnel you manage from Cloudflare's dashboard instead, route `HOST` to the service `http://localhost:8080` there.

Cloudflare passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds. It takes request bodies of up to 100 MB on its Free and Pro plans, more than the 50 MB OneUptime's ingress takes.

Cloudflare passes on only the names it serves: status pages, dashboards and forms on their own domains reach the tunnel only as zones of your Cloudflare account, each routed to the tunnel with a rule of its own above the last one, or as custom hostnames of Cloudflare for SaaS.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Cloudflare and the ingress, as `cloudflared` adds no address to `X-Forwarded-For`. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
An Application Load Balancer ends TLS with a certificate from AWS Certificate Manager, and forwards each request to port 80 of this server. As with any proxy on another machine, skip the first step above: the ingress stays on ports 80 and 443, and only the load balancer's security group may reach them. Set up the load balancer with:

- A target group with the protocol `HTTP` and the port `80`, this server as its target, and health checks on the path `/status/live`, which OneUptime answers whatever the host name.
- A listener for `HTTPS` on port 443, with your certificate, that forwards to the target group, and one for `HTTP` on port 80 that redirects to HTTPS.
- An idle timeout of 300 seconds in the load balancer's attributes, in place of 60, as long as OneUptime's own ingress waits for its slowest answers.

The load balancer passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It limits no request body, and OneUptime's ingress refuses one over 50 MB.

`config.env` keeps the settings of the step that tells OneUptime it is behind a proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts the load balancer and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Each of them sends `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### Ihre Instanz über den Proxy öffnen

Öffnen Sie `https://oneuptime.example.com`. Sie sollten die Anmeldeseite von OneUptime sehen, ausgeliefert mit dem Zertifikat Ihres Proxys.
:::

> [!NOTE]
> OTLP over HTTP (`/otlp`) reaches OneUptime through your proxy as it is. For OTLP over gRPC, have your proxy pass it on to port 4317: see [Through your own proxy](#through-your-own-proxy).

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **Weitere Felder**, or put Caddy or HAProxy in front of OneUptime instead.

#### Let Caddy order the certificates

Before Caddy orders a certificate for a name it has none for, it asks OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` answers `200` for the domain of a status page, a dashboard or a form whose CNAME record OneUptime has verified, and `404` for any other name, so nobody can make Caddy order certificates for names of their own. Replace the Caddyfile of the steps above with:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Reload Caddy, for example with `sudo systemctl reload caddy`. `config.env` keeps the settings of the steps above, `TRUSTED_PROXY_HOPS=2` included: Caddy replaces any `X-Forwarded-For` a visitor sends with the address it sees.

The first visit to a newly verified domain waits a few seconds while Caddy orders its certificate. A domain verified in the last minute may answer `404` until the minute is over, as OneUptime keeps each answer a minute. Caddy passes each name on as the browser sent it, so OneUptime serves that domain's status page, dashboard or form.

#### Pass the domains on to OneUptime with HAProxy

Here HAProxy ends TLS for `HOST` with its own certificate, and passes every other name on whole to OneUptime's ingress, which orders each domain's certificate from Let's Encrypt and serves it, as it does with no proxy in front. A connection passed on whole has no `X-Forwarded-For` for the proxy to add the visitor to, so HAProxy names each visitor with the PROXY protocol instead, on every connection it opens to the ingress, `HOST`'s included. The ingress then adds the only `X-Forwarded-For` entry OneUptime counts, so `TRUSTED_PROXY_HOPS` goes back to `1`.

The ingress sees HAProxy's connections come from the gateway of OneUptime's Docker network. Print its address:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Put it in `config.env`, in place of `172.18.0.1`, next to the settings of the steps above:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy reads `HOST`'s certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :80
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :443
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host 127.0.0.1:4443 send-proxy-v2

frontend oneuptime_host
    bind 127.0.0.1:4443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem accept-proxy
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

## Send OTLP over gRPC

The ingress takes OTLP over gRPC without TLS on port 4317 of the server, the OpenTelemetry default, where `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` publishes it. Point an exporter at `oneuptime.example.com:4317` with TLS off, and send your ingestion key in the `x-oneuptime-token` header. In an OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime serves its address over HTTPS itself, with a Let's Encrypt certificate (`PROVISION_SSL=true`) or [your own](#use-your-own-certificate) (`SSL_CERTIFICATE_FILE`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS and passes gRPC on to port 4317 as HTTP/2 without TLS. With the proxy on this server, publish the port on the loopback address only, as [Use your own reverse proxy](#einen-eigenen-reverse-proxy-verwenden) does:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Then have the proxy send the OTLP gRPC services there, next to what it sends to OneUptime already:

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	@otlpGrpc path /opentelemetry.proto.collector.*
	reverse_proxy @otlpGrpc h2c://localhost:4317
	reverse_proxy localhost:8080
}
```
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
server {
    listen 443 ssl;
    http2 on;
    server_name oneuptime.example.com;

    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
        # The limit OneUptime's own ingress uses for gRPC.
        client_max_body_size 4M;
    }

    location / {
        proxy_pass http://127.0.0.1:8080;
    }
}
```
Add the `location` and `http2 on;` to the server you already have, and keep its certificate and `proxy_set_header` lines. Nginx before 1.25.1 takes `listen 443 ssl http2;` instead of `http2 on;`.
@tab Traefik
```yaml title="traefik-dynamic.yaml"
http:
  routers:
    oneuptime-otlp-grpc:
      rule: Host(`oneuptime.example.com`) && PathPrefix(`/opentelemetry.proto.collector.`)
      service: oneuptime-otlp-grpc
      tls: {}
  services:
    oneuptime-otlp-grpc:
      loadBalancer:
        servers:
          - url: h2c://127.0.0.1:4317
```
:::

Exporters then send to `oneuptime.example.com:443` over TLS, without `insecure: true`. With the proxy on another machine, point it at port 4317 of this server rather than `127.0.0.1:4317`, and let only the proxy reach that port.

### Close the port

Leave the setting empty in `config.env`, and run `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP keeps working on `ONEUPTIME_HTTP_PORT`. A `config.env` from before this setting has no line for it, so the port stays closed until `npm run update` adds the line. `NGINX_HTTP2=off` turns gRPC off on this port too.

`npm run doctor` sends the port a call with no key, as an exporter would, and says whether OneUptime answers it.

## Besucheradressen

OneUptime counts each visitor by the address they connect from: the sign-in limits, the other limits per address, and the IP allowlists of status pages and dashboards all read it. Three setups need a setting for that address to be the visitor's own:

| Setup | Einstellung |
| --- | --- |
| Personen erreichen OneUptime über IPv6, zum Beispiel über einen `AAAA`-Eintrag | IPv6 im Netzwerk von OneUptime, in `docker-compose.override.yml` |
| Ihr eigener Reverse Proxy steht vor OneUptime | `TRUSTED_PROXY_HOPS=2`, mit dem Ingress veröffentlicht auf `127.0.0.1` (siehe [Einen eigenen Reverse Proxy verwenden](#einen-eigenen-reverse-proxy-verwenden)) |
| A load balancer that ends each connection itself is in front: DigitalOcean's, Hetzner's, a Linode NodeBalancer, an AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, with the load balancer's addresses (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)) |

Ohne IPv6 im Netzwerk von OneUptime reicht Docker jeden Besucher, der über IPv6 kommt, von einer eigenen Adresse aus an OneUptime weiter, und OneUptime zählt sie alle als einen Besucher: Die fehlgeschlagenen Anmeldungen einer Person können die anderen aussperren. Um IPv6 einzuschalten, brauchen Sie Docker Engine 27 oder neuer (`docker version` zeigt Ihre).

:::steps
### IPv6 einschalten

Legen Sie `docker-compose.override.yml` neben `docker-compose.yml` an, oder ergänzen Sie Ihre vorhandene Datei; `npm start` und `npm run update` lesen sie:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### OneUptime neu starten

```bash
npm stop
npm start
```

OneUptime hält an und startet wieder, mit IPv6 in seinem Netzwerk. Ihre Daten bleiben erhalten. Docker kann kein Netzwerk entfernen, mit dem ein eigener Container noch verbunden ist, etwa ein Reverse Proxy: Trennen Sie ihn vorher vom Netzwerk von OneUptime und verbinden Sie ihn danach wieder. Bricht `npm start` mit `has active endpoints` ab, trennen Sie ihn und führen dann `npm stop` und `npm start` erneut aus.

### Das Netzwerk prüfen

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

Es gibt `"EnableIPv6": true,` aus.
:::

### Behind a load balancer that sends the PROXY protocol

A load balancer that ends each connection itself passes every visitor on to OneUptime from its own address, so OneUptime counts all of them as one visitor. Most such load balancers can send the PROXY protocol, which names the visitor at the start of each connection: in DigitalOcean's and Hetzner's load balancer settings it is a switch called **Proxy Protocol**, and on a Linode NodeBalancer the **Proxy Protocol** of each port's configuration.

Turn it on at the load balancer and in `config.env` at the same time. With it on, the ingress takes only connections that open with the PROXY protocol where `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` and `ONEUPTIME_OTLP_GRPC_PORT` publish it, and drops any other:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` are the addresses the load balancer connects to this server from, separated by commas: the range of its private network, or its own addresses. OneUptime takes the visitor's address from the PROXY protocol only on connections from them, and a connection from anywhere else keeps its own. Then run `npm start`, which stops if the switch is on without an address.

Let nothing but the load balancer reach those ports, with your cloud provider's firewall: whoever reaches them from an address you trust can name any address as theirs.

This server's own requests, from the bundled probes, the check that ends `npm start` and `npm run doctor`, go to `127.0.0.1:7848`, where the ingress takes them without the PROXY protocol while it is on; `npm start` points the probes there, and says so. Keep `TRUSTED_PROXY_HOPS` as it is: a load balancer that sends the PROXY protocol adds no `X-Forwarded-For`.

The [standalone quickstart](#eigenständiger-schnellstart-ohne-klonen-ohne-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

Wenn sich mehrere Personen von einer privaten Netzwerkadresse aus anmelden, sagt das die Seite **OneUptime-Zustand** im Admin Dashboard, mit der Einstellung, die das ändert.

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, LLM providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
| The probe, for the sites it monitors | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` and `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, as it pulls OneUptime's images | The Docker daemon's own proxy |

Before it pulls anything, `npm start` warns when a proxy is set but the Docker daemon has none, and when your shell has a proxy that `config.env` does not name.

:::steps
### Set the proxy in config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

A user name and password go in the URL, percent-encoded: `http://user:p%40ss@proxy.corp.example:3128` for the password `p@ss`. Name the proxy by an address the containers reach. Inside a container, `127.0.0.1` and `localhost` are the container itself, not this server.

OneUptime's own services are always reached directly. `NO_PROXY` names the other hosts to reach directly, separated by commas: a name, a suffix such as `.corp.example`, or a range such as `10.0.0.0/8`. A `config.env` from before these lines does not have them: `npm run update` adds them.

### Give the Docker daemon the proxy

On Linux, open a drop-in for Docker's service:

```bash
sudo systemctl edit docker
```

Add these lines and save:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Restart Docker. OneUptime's containers stop while it restarts:

```bash
sudo systemctl restart docker
```

`docker info` now shows the proxy as `HTTP Proxy` and `HTTPS Proxy`. On Docker Desktop, set it in Docker Desktop's own settings instead, under Resources, then Proxies.

### Start OneUptime with the proxy

```bash
npm start
```

The containers are created again with the proxy. `docker compose restart` does not read `config.env` again.
:::

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says. See [Private Network Access](/docs/self-hosted/private-network-access#behind-an-outbound-proxy) for which connections use the proxy.

## Trust your own certificate authority

OneUptime trusts the public certificate authorities. A server whose certificate your own certificate authority signed is refused until OneUptime trusts that authority too: an SMTP relay, an SSO provider, a webhook, a site you monitor, or a proxy that inspects TLS. One setting makes every part of OneUptime trust it.

:::steps
### Put the certificates on the server

Copy the certificate of your certificate authority into the `certs` folder of the OneUptime folder, and let every user of the server read it:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

The file is in PEM form: it starts with `-----BEGIN CERTIFICATE-----`. To trust several authorities, put their certificates one after another in the file. A certificate in DER form converts with `openssl x509 -inform der -in ca.crt -out ca.pem`. Git leaves your files in the `certs` folder alone.

### Name the file in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

A path that does not start with `/` is read from the OneUptime folder. A `config.env` from before this setting does not have the line: `npm run update` adds it.

### Start OneUptime with your certificate authority

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, LLM providers, Let's Encrypt or [your own ACME server](#order-certificates-from-another-acme-server-or-over-dns), and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#eigenständiger-schnellstart-ohne-klonen-ohne-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

Each container reads the file as it starts. After you change what the file holds, restart OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` and `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` reach no container, so they change nothing: `npm run doctor` says so when it finds them. Do not turn certificate checks off to reach such a server. Anyone on the network could then read and change what OneUptime sends.

`TWILIO_CA_BUNDLE`, when set, names the only certificate authorities that OneUptime's requests to Twilio trust: not the public ones, and not yours. Leave it empty, and those requests trust both.

**OneUptime Health** in the Admin Dashboard warns 30 days before one of your certificate authorities expires, and says when one has expired or the file cannot be read. The Support Bundle lists them in `trustedCaCertificates`: the name, issuer, expiry date and fingerprint of each one, never the file itself.

## Checkliste für den Produktivbetrieb

Docker Compose betreibt jeden Dienst einmal auf einem einzigen Server, was zu kleinen Teams und Homelabs passt. Bevor Sie sich darauf verlassen, gehen Sie diese Liste durch.

| Bereich | Was zu tun ist |
| --- | --- |
| **Geheimnisse** | Kein Wert in `config.env` ist noch ein Platzhalter `please-change-this-to-random-value`. Siehe [Zufällige Geheimnisse erzeugen](#zufällige-geheimnisse-erzeugen), und [Das Datenbankpasswort ändern](#das-datenbankpasswort-ändern) für eine Installation, die mit dem Platzhalter in `DATABASE_PASSWORD` gestartet ist. Nur Sie können `config.env` lesen: `npm run doctor` meldet, wenn andere Benutzer des Servers es können, und `npm run doctor -- --fix` ändert das. Siehe [Geheimnisse in Ihrem Secret Store aufbewahren](/docs/self-hosted/hardening#keep-secrets-in-your-secret-store). |
| **HTTPS** | OneUptime ist über HTTPS erreichbar, und `HTTP_PROTOCOL=https` ist gesetzt. Siehe [HTTPS einrichten](#https-einrichten). |
| **Registrierungen** | Sobald Ihr Team Konten hat, schalten Sie im Admin Dashboard unter **Einstellungen > Authentifizierung** die Option **Registrierung erlauben** aus. |
| **Anmeldelinks** | Die Anmeldeseite bietet an, Personen per E-Mail einen Link zu senden, der sie anmeldet; dafür ist ein Mailserver nötig. Wenn Sie das nicht möchten, schalten Sie im Admin Dashboard unter **Einstellungen > Authentifizierung** die Option **Anmeldung mit einem per E-Mail gesendeten Link erlauben** aus. Siehe [Mit einem per E-Mail gesendeten Link anmelden](/docs/introduction/your-account#mit-einem-per-e-mail-gesendeten-link-anmelden). |
| **Firewall** | Nur die Ports 80 und 443 (und SSH) sind zum Internet hin offen. OneUptime veröffentlicht den PostgreSQL-Port 5400 nur auf `127.0.0.1`. Schließen Sie jeden anderen Port, den Sie veröffentlichen, mit der Firewall Ihres Cloud-Anbieters: `ufw`-Regeln gelten nicht für Ports, die Docker veröffentlicht. |
| **Start beim Hochfahren** | Docker startet bei jedem Hochfahren, sodass OneUptime nach einem Neustart wieder da ist. Auf einem Server mit systemd gibt `systemctl is-enabled docker` `enabled` aus; tut es das nicht, führen Sie `sudo systemctl enable docker` aus. Das Installationsprogramm schaltet das ein, und `npm start` und `npm run doctor` melden, wenn es aus ist. |
| **Besucheradressen** | Die Seite **OneUptime-Zustand** im Admin Dashboard meldet nicht, dass sich mehrere Personen von einer Adresse aus anmelden. Siehe [Besucheradressen](#besucheradressen). |
| **Backups** | PostgreSQL wird täglich gesichert, und die Kopien verlassen den Server. Siehe [Sichern und wiederherstellen](#sichern-und-wiederherstellen). Eine Wiederherstellung wurde geübt: siehe [Notfallwiederherstellung](/docs/installation/disaster-recovery#eine-wiederherstellung-üben). |
| **E-Mail** | Im Admin Dashboard ist unter **Einstellungen > Benachrichtigungen > E-Mails** ein Mailserver eingerichtet, damit OneUptime Einladungen und Benachrichtigungen senden kann. Siehe [SMTP](/docs/emails/smtp). |
| **Festplatte** | Der freie Speicherplatz wird überwacht. ClickHouse wächst mit der Telemetrie, die Sie aufbewahren (siehe [Dimensionierung & Kapazitätsplanung](/docs/installation/sizing)); das Log jedes Containers ist auf 50 MB (3 rotierte Dateien) begrenzt. Das Datenverzeichnis von Docker liegt auf einem Datenträger mit Platz zum Wachsen: siehe [Die Daten von OneUptime auf einen eigenen Datenträger legen](#die-daten-von-oneuptime-auf-einen-eigenen-datenträger-legen). |
| **Updates** | OneUptime wird mindestens einmal pro Woche aktualisiert. Releases erscheinen häufig. Siehe [OneUptime aktualisieren](#oneuptime-aktualisieren). |
| **Überwachung von außen** | Jemand außerhalb von OneUptime erfährt, wenn es ausfällt. Siehe [OneUptime von außen überwachen](#oneuptime-von-außen-überwachen). |
| **Eigene Metriken** | OneUptime sendet seine eigenen Metriken, Traces und Logs an etwas außerhalb von OneUptime, das anhand davon warnt. Siehe [OneUptime überwachen](/docs/self-hosted/monitor-oneuptime). |
| **Hochverfügbarkeit** | Wenn Sie sie brauchen, wechseln Sie zum [Helm-Chart](https://artifacthub.io/packages/helm/oneuptime/oneuptime) auf Kubernetes. Siehe [OneUptime umziehen](/docs/installation/move). |

### Das Datenbankpasswort ändern

PostgreSQL behält das Passwort, mit dem es angelegt wurde: Ändern Sie nur `DATABASE_PASSWORD` in `config.env`, sperren Sie OneUptime aus seiner Datenbank aus. Um einer Installation, die mit dem Platzhalter gestartet ist, ein eigenes Passwort zu geben, ändern Sie es in PostgreSQL und in `config.env` zugleich und starten OneUptime dann neu:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

Wenn Sie `DATABASE_BACKUP_PASSWORD` und `DATABASE_RESTORE_PASSWORD` gesetzt haben, geben Sie ihnen ebenfalls den neuen Wert.

## Sichern und wiederherstellen

PostgreSQL enthält alles, was Sie konfigurieren: Monitore, Vorfälle, Statusseiten, Benutzer. `npm run backup` schreibt es als Dump in eine Datei im Ordner `Backups`, und `npm start` plant das für jede Nacht ein. Die Enterprise Edition kann PostgreSQL und ClickHouse außerdem nach Zeitplan aus dem Admin Dashboard in Speicher sichern, der Ihnen gehört: siehe [Backups](/docs/installation/backups). [Notfallwiederherstellung](/docs/installation/disaster-recovery) sagt, wie viel jede Art der Sicherung verlieren kann und wie Sie eine Wiederherstellung üben.

:::steps
### Dem Backup-Skript das Datenbankpasswort geben

Lassen Sie `DATABASE_BACKUP_PASSWORD` in `config.env` leer, um `DATABASE_PASSWORD` automatisch wiederzuverwenden (oder setzen Sie ein eigenes Passwort für externes PostgreSQL).

### Das Backup ausführen

```bash
npm run backup
```

Es ruft Docker direkt ohne `sudo` auf und schreibt `Backups/db-<date>T<time>Z-v<version>.backup`, benannt nach dem Zeitpunkt, zu dem es begann, in UTC, und nach der OneUptime-Version, die es erstellt hat. Nach einem erfolgreichen Backup löscht es die Backups, die mehr als `BACKUP_KEEP_DAYS` Tage davor erstellt wurden (standardmäßig 14; 0 behält alle), und es startet nicht, wenn der Ordner weniger Platz hat als die Größe des letzten Backups plus ein Fünftel, statt den Datenträger zu füllen, auf dem die Datenbank liegt. Sichern Sie `config.env` (vor allem `ENCRYPTION_SECRET` oder die Datei, die `ENCRYPTION_SECRET_FILE` nennt) separat. Führen Sie es als der Benutzer aus, dem `config.env` gehört, oder als root: Niemand sonst kann eine private `config.env` lesen.

Jeder Lauf teilt OneUptime mit, wie er ausgegangen ist: Server-Einrichtung im Admin Dashboard zeigt dann, wann das letzte Backup fertig wurde, und sagt es, wenn ein Backup fehlgeschlagen ist oder das letzte älter als eine Woche ist. Ein Lauf, dessen Dump fehlgeschlagen ist, sagt das und endet mit einem Fehler, sodass ein Cron-Job es bemerkt.

Ein Backup, das fehlschlägt, oder eine Woche ohne Backup ist etwas, das in „OneUptime-Zustand“ zu beheben ist, und Master-Admins erfahren es über ihre [Ausfallbenachrichtigungen](/docs/emails/email-providers#erfahren-wenn-e-mail-oder-die-sonden-ausfallen), und noch einmal, sobald Backups wieder funktionieren.

### Das nächtliche Backup prüfen

`npm start` plant `npm run backup` für jeden Tag um 03:00 Uhr Serverzeit ein: mit einem systemd-Timer, `oneuptime-backup.timer`, wenn es als root läuft, sonst in `/etc/cron.d/oneuptime-backup`, sonst in Ihrer crontab. Jeder geplante Lauf schreibt, was er getan hat, in `Backups/backup.log` und lässt neben seinem Dump 2 GB auf dem Datenträger frei (ein Zehntel bei einem Datenträger unter 20 GB): Ist weniger Platz da, erstellt er keinen Dump, und Server-Einrichtung meldet, dass das Backup aus Mangel an Speicherplatz fehlgeschlagen ist. Wo es ein systemd-Timer ist, zeigt dieser Befehl, wann er das nächste Mal läuft:

```bash
systemctl list-timers oneuptime-backup.timer
```

In einer crontab zeigt `crontab -l` den Eintrag. Um zu einer anderen Zeit zu sichern, setzen Sie `BACKUP_AT` in `config.env` (etwa `BACKUP_AT=01:30`) und führen `npm start` aus. Um den Zeitplan abzuschalten, setzen Sie `BACKUP_SCHEDULE=off` und führen `npm start` aus. `npm run doctor` meldet, wenn der Zeitplan fehlt oder veraltet ist, und `npm run doctor -- --fix` stellt ihn wieder her. `npm start` plant nichts ein, solange die geplanten Backups der Enterprise Edition an sind oder ein eigener Cronjob `npm run backup` ausführt. `backup.sh` und `restore.sh` laufen aus ihrem eigenen Ordner, sodass `bash /opt/oneuptime/backup.sh` aus jedem Ordner funktioniert.

### Check that a backup restores

A backup that was written is not yet a backup that restores. To check one, run:

```bash
npm run backup -- --verify
```

After the backup, it restores the dump into a scratch PostgreSQL in Docker, with `pg_restore --exit-on-error`, counts its projects, and removes the scratch PostgreSQL. Nothing OneUptime uses changes. When the dump does not restore, the run says why and ends with an error, and the dump is kept. Set `BACKUP_VERIFY=weekly` in `config.env`, and the nightly backup checks its dump once a week, and every night after a check that did not pass.

The check needs free disk space where Docker keeps its data, for a second copy of the database. When there is not enough, or Docker cannot start the scratch PostgreSQL, the check does not run: the run says why and ends with an error, and the backup is kept. Each check tells OneUptime how it went, so Server Setup shows when a backup last restored and how long the restore took. With `BACKUP_VERIFY=weekly` and no check passed in 30 days, Server Setup says the backups are not proven restorable.

### Die Backups vom Server kopieren

Ein Backup auf derselben Festplatte wie die Datenbank übersteht den Verlust dieser Festplatte nicht.

Setzen Sie `BACKUP_OFFSITE_DESTINATION` in `config.env`, und `npm run backup` kopiert jedes Backup, das es erstellt, dorthin, prüft, dass die Kopie die Größe des Backups hat, und löscht dort die Kopien, die mehr als `BACKUP_KEEP_DAYS` Tage davor erstellt wurden, nie die, die es gerade erstellt hat. Es kopiert mit rclone, im Docker-Image `rclone/rclone`, es gibt also nichts zu installieren. Bleibt die Einstellung leer, wie ausgeliefert, bleiben die Backups nur auf diesem Server. `BACKUP_OFFSITE_DESTINATION` ist eines der folgenden Ziele:

- `s3://my-bucket/oneuptime`: ein Ordner in einem Amazon-S3-Bucket. Tragen Sie die Region des Buckets in `BACKUP_OFFSITE_REGION` ein (`us-east-1`, wenn leer) und einen Zugriffsschlüssel in `BACKUP_OFFSITE_ACCESS_KEY_ID` und `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, oder keinen von beiden auf einem Server, dessen Instanzrolle den Bucket verwenden darf.
- Dasselbe in einem Speicher, der S3 spricht, etwa MinIO, Cloudflare R2, Backblaze B2 oder Wasabi, mit seiner Adresse in `BACKUP_OFFSITE_ENDPOINT`, etwa `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: ein Ordner auf einem Server, den Sie über SSH erreichen. Der Pfad beginnt im Wurzelverzeichnis dieses Servers, sodass `sftp://backup@nas.example.com/~/oneuptime` ein Ordner im Home-Ordner von `backup` ist, und `nas.example.com:2222` verbindet sich mit Port 2222. Es meldet sich mit dem privaten Schlüssel an, den `BACKUP_OFFSITE_SSH_KEY` nennt, sonst mit `~/.ssh/id_ed25519`, `id_ecdsa` oder `id_rsa`, und nur bei einem Server, dessen Schlüssel in `~/.ssh/known_hosts` steht: Verbinden Sie sich einmal mit `ssh` mit ihm, um ihn dort einzutragen. Das sind die Dateien des Benutzers, der das Backup ausführt; das nächtliche Backup läuft als der Benutzer, der `npm start` ausgeführt hat.
- `/mnt/nas/oneuptime`: ein Ordner auf diesem Server, etwa eine dort eingehängte Netzwerkfreigabe.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

Der Schlüssel oder das SSH-Konto muss dort Dateien schreiben, lesen, auflisten und löschen dürfen. `npm run doctor` tut jedes davon mit einer Testdatei und meldet, was fehlgeschlagen ist, sodass ein Fehler vor dem nächtlichen Backup auffällt. Die Schlüssel und die Passphrase werden nie angezeigt oder in `Backups/backup.log` geschrieben. Nur das PostgreSQL-Backup wird kopiert, die unten beschriebenen ClickHouse-Backups nicht.

Schlägt eine Kopie fehl, bleibt das Backup im Ordner `Backups`, der Lauf nennt den Grund und endet mit einem Fehler, und Server-Einrichtung zeigt das Backup als fehlgeschlagen an, mit dem Hinweis, dass das letzte Backup nicht vom Server kopiert wurde. Andernfalls zeigt Server-Einrichtung, ob das letzte Backup vom Server kopiert wurde oder nur auf diesem Server liegt.

Um auch `config.env` zu kopieren, mit dem `ENCRYPTION_SECRET`, das eine Wiederherstellung braucht, setzen Sie `BACKUP_OFFSITE_INCLUDE_CONFIG=true` und eine lange Passphrase in `BACKUP_OFFSITE_PASSPHRASE`. Neben jedes Backup wird `config.env` dann mit dieser Passphrase verschlüsselt kopiert, als `config-<date>T<time>Z-v<version>.env.enc`. So lesen Sie die Kopie, mit OpenSSL 1.1.1 oder neuer, das nach der Passphrase fragt:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Bewahren Sie die Passphrase woanders als auf diesem Server auf, etwa in einem Passwortmanager: Ohne sie lässt sich die Kopie von `config.env` nicht lesen.
:::

Nur der Server selbst erreicht PostgreSQL: Es antwortet auf Port 5400 von `127.0.0.1`. Um es von einem anderen Rechner aus zu sichern, öffnen Sie von diesem Rechner einen SSH-Tunnel und verbinden sich dann mit dessen eigenem Port 5400:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details PostgreSQL auf einer Adresse im privaten Netzwerk veröffentlichen
Wenn ein Werkzeug in Ihrem privaten Netzwerk PostgreSQL ohne Tunnel erreichen muss, veröffentlichen Sie es zusätzlich auf der Adresse des Servers in diesem Netzwerk, auf einem eigenen Port. Legen Sie `docker-compose.override.yml` neben `docker-compose.yml` an; `npm start` und `npm run update` lesen sie:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

Setzen Sie die eigene private Adresse des Servers an die Stelle von `10.0.0.5`, nie eine öffentliche, und geben Sie PostgreSQL zuerst ein eigenes Passwort (siehe [Das Datenbankpasswort ändern](#das-datenbankpasswort-ändern)). Führen Sie dann `npm start` aus, und PostgreSQL antwortet auch auf Port 5401 dieser Adresse.
:::

ClickHouse bewahrt Ihre Telemetrie im Docker-Volume `oneuptime_clickhouse` auf. So sichern Sie ClickHouse zusammen mit PostgreSQL:

- **Kleine Instanzen**: Übergeben Sie `--with-clickhouse` (`npm run backup -- --with-clickhouse`, oder setzen Sie `BACKUP_CLICKHOUSE=true` in `config.env`), um jede ClickHouse-Tabelle nach `Backups/clickhouse-<date>T<time>Z-v<version>/` zu exportieren.
- **Große Telemetriemengen (natives `BACKUP DATABASE`)**: Setzen Sie `CLICKHOUSE_BACKUP_DESTINATION` in `config.env` auf den Ort, an den ClickHouse das Backup schreibt, und führen Sie `npm run backup -- --clickhouse-native-backup` aus (oder setzen Sie `CLICKHOUSE_NATIVE_BACKUP=true`). `File('clickhouse-{BACKUP}/')` legt es im Volume `oneuptime_clickhouse` ab und braucht keine Einrichtung; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` hält es vom Server fern. ClickHouse schreibt es komprimiert, ohne Zeilen durch das Skript zu leiten.

`--with-clickhouse` sichert jede Tabelle, die Zeilen enthält, genau einmal, nicht die Tabellen und Sichten darüber, die OneUptime selbst wieder anlegt. Die Zeilen werden unkomprimiert geschrieben, und ein Lauf wird abgelehnt, wenn der Ordner keinen Platz für sie hat. Keiner der beiden Wege sichert die Adress- und Benutzertresore der Sicherheitsereignisse, die nur 30 Tage lang festhalten, wer hinter einer Adresse oder einem Benutzer steckte.

Im Ziel eines nativen Backups wird `{BACKUP}` zum Namen des Dumps, sodass jedes Backup einen eigenen Ort hat: ClickHouse überschreibt kein Backup, daher schlägt ein Ziel mit `{DAY}` einen Monat später fehl, wenn das Backup dieses Tages schon dort liegt. Ein `File(...)`-Backup braucht Platz auf der Festplatte von ClickHouse, und ein Lauf wird abgelehnt, wenn zu wenig frei ist; es wird mit seinem Dump gelöscht. Eines in S3 bleibt, bis die Lebenszyklusregeln des Buckets es löschen. Die Schlüssel stehen nie auf einer Befehlszeile oder in dem, was das Backup ausgibt.

Schlägt der ClickHouse-Teil eines Laufs fehl, endet der Lauf mit einem Fehler, und Server-Einrichtung zeigt das Backup als fehlgeschlagen an, mit dem Hinweis, dass PostgreSQL gesichert wurde, das ClickHouse-Backup aber fehlgeschlagen ist.

Um ClickHouse zusammen mit PostgreSQL wiederherzustellen, führen Sie `npm run restore -- --with-clickhouse` aus. Der Export wird in eine neue ClickHouse-Datenbank wiederhergestellt, die erst danach an die Stelle der Datenbank von OneUptime tritt; diese bleibt als `oneuptime_old_<time>` erhalten, ohne ihre materialisierten Sichten. Schlägt ein Schritt fehl, bleibt die Datenbank von ClickHouse, wie sie war. Wenn Sie mit den wiederhergestellten Daten zufrieden sind, löschen Sie die alte mit dem Befehl, den die Wiederherstellung am Ende ausgibt.

Um stattdessen ein natives Backup wiederherzustellen, führen Sie `npm run restore -- --clickhouse-native-restore` aus: Es wird auf die gleiche Weise wiederhergestellt. Das Backup schreibt ohne seine Schlüssel neben den Dump, wohin es ging, in `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`; eines in S3 wird daher mit den Schlüsseln in `CLICKHOUSE_BACKUP_DESTINATION` wiederhergestellt. `--with-clickhouse` stellt es ebenfalls wieder her, wenn das Backup keinen Export hat. Um eines von einem anderen Ort wiederherzustellen, geben Sie ihn an: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

Um PostgreSQL wiederherzustellen, lassen Sie PostgreSQL laufen und setzen `DATABASE_RESTORE_*` in `config.env` (bleibt `DATABASE_RESTORE_PASSWORD` leer, wird `DATABASE_PASSWORD` wiederverwendet). Führen Sie dann `npm run restore` (oder `bash restore.sh`) aus: Es stellt das neueste Backup im Ordner `Backups` wieder her und zeigt, bevor es nachfragt, wann dieses Backup erstellt wurde, wie alt es ist, seine Größe und die Version, die es erstellt hat, und listet die fünf neuesten auf. Um ein anderes wiederherzustellen, nennen Sie es: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, oder setzen Sie `DATABASE_RESTORE_FILENAME` auf seinen Namen. Backups, die ein älteres Release `db-<day of the month>.backup` genannt hat, werden genauso wiederhergestellt. Bevor es nachfragt, prüft es auch, ob `ENCRYPTION_SECRET` der Schlüssel ist, mit dem das Backup verschlüsselt wurde, und hält an, wenn nicht: Setzen Sie `ENCRYPTION_SECRET` auf den Wert, den es auf der Installation hatte, die das Backup erstellt hat, und führen Sie es dann erneut aus.

Die Wiederherstellung stoppt OneUptime selbst und startet es am Ende wieder, lassen Sie es also laufen. Bevor sie etwas ändert, sichert sie die Datenbank in ihrem jetzigen Zustand in `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` überspringt das). Sie stellt das Backup in eine neue Datenbank wieder her, bringt diese auf die installierte Version von OneUptime und setzt sie erst dann an die Stelle der Datenbank von OneUptime, die sie als `oneuptimedb_old_<time>` behält. Schlägt ein Schritt fehl, nennt sie ihn, und die Datenbank von OneUptime bleibt, wie sie war. Sobald Sie mit den wiederhergestellten Daten zufrieden sind, löschen Sie die alte Datenbank mit dem Befehl, den die Wiederherstellung am Ende ausgibt.

Ein Backup lässt sich auf der Version von OneUptime wiederherstellen, die es erstellt hat, oder auf einer neueren. Um auf eine ältere Version zurückzugehen, setzen Sie zuerst `APP_TAG` in `config.env` darauf, führen `npm run update` aus und stellen dann ein Backup wieder her, das diese Version erstellt hat. Mit einem eigenen PostgreSQL (`DATABASE_RESTORE_HOST`) braucht dessen Benutzer das Recht, Datenbanken anzulegen (`ALTER USER <user> CREATEDB;`), und muss Eigentümer der Datenbank von OneUptime oder Superuser sein.

> [!CAUTION]
> `restore.sh` ersetzt die ganze Datenbank durch das Backup: Was sich seit der Erstellung des Backups geändert hat, ist aus OneUptime verschwunden. Es fragt nach, bevor es beginnt; prüfen Sie das Backup und den Datenbanknamen, die es anzeigt.

## Nur betreiben, was Sie brauchen

Viele Server betreiben OneUptime für eine einzige Aufgabe, etwa um Websites zu überwachen und eine Statusseite zu veröffentlichen. Ein Master-Administrator kann die Produkte, die niemand nutzt, für alle Projekte des Servers auf einmal ausschalten, im Admin Dashboard unter **Einstellungen > Produkte**.

- **Voreinstellungen** setzen alle Schalter mit einem Klick: **Monitoring und Status-Seiten** behält Monitore, Vorfälle, Bereitschaft, Statusseiten und Geplante Wartung; **Reaktion auf Vorfälle** fügt Warnungen, SLOs, Arbeitsabläufe und Runbooks hinzu; **Alles** behält alle Produkte. **Produkte einzeln auswählen** schaltet ein einzelnes Produkt um. Benutzer, Teams und Projekteinstellungen sind immer eingeschaltet.
- Ein ausgeschaltetes Produkt verschwindet aus dem Menü **Produkte** jedes Projekts, von der Startseite und aus der Suche, und **Projekteinstellungen > Produkte** zeigt es als ausgeschaltet an. Ein Link auf eine seiner Seiten sagt, dass das Produkt auf diesem Server ausgeschaltet ist und wer es einschalten kann.
- Die API, Arbeitsabläufe und die Apps für Slack, Microsoft Teams und Mattermost lehnen es ab, Datensätze des Produkts anzulegen, zu ändern oder zu löschen, und KI fragen lässt es aus. Lesen funktioniert weiterhin, weil Produkte, die eingeschaltet bleiben, Datensätze anderer zeigen: Ein Vorfall nennt seine Monitore.
- OneUptime AI beginnt keine Arbeit am Produkt: keine Untersuchung, keinen Postmortem-Entwurf, keine Behebung, keine Code-Korrektur und keinen Einblick. Solange Runbooks ausgeschaltet ist, wird ein Runbook weiterhin von seinem eigenen Zeitplan, seinem Webhook und seinen Regeln gestartet, und nichts anderes startet eines: weder eine Person noch die automatische Behebung, OneUptime AI oder ein Sicherheits-Playbook.
- Nichts wird gelöscht, und was bereits läuft, läuft weiter: Monitore prüfen weiter, veröffentlichte Statusseiten bleiben erreichbar, und Telemetrie kommt weiter an, es sei denn, Sie stoppen auch die Telemetrieaufnahme. Ein wieder eingeschaltetes Produkt kommt so zurück, wie es war.

Um die Produkte als Code festzulegen, setzen Sie `SERVER_PRODUCTS` in `config.env` (Helm: `products.onThisServer`) auf `everything`, `monitoring-and-status-pages`, `incident-response` oder die Produkte, die eingeschaltet bleiben sollen, nach ihrem Schlüssel, etwa `monitors,incidents,on-call,status-pages`. Das ist ein Startwert: Sobald ein Administrator **Einstellungen > Produkte** speichert, gilt, was er gespeichert hat.

### Das Profil Monitoring und Status-Seiten

Für einen Server, der nur Websites und APIs überwacht und Statusseiten veröffentlicht, setzen Sie diese Werte in `config.env` und führen dann `npm start` aus:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| Einstellung | Was sie tut |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | Jedes Projekt bietet Monitore, Vorfälle, Bereitschaft, Statusseiten und Geplante Wartung an. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime behält keine der Logs, Metriken, Traces oder Profile, die ihm gesendet werden. Auch die SNMP-Traps, die Sonden weiterleiten, werden nicht als Logs behalten, lösen aber über die Monitore, die auf sie achten, weiterhin Vorfälle und Warnungen aus. Protokolle, Metriken, Traces, Leistungsprofile und Ausnahmen werden als ausgeschaltet angezeigt. |
| `GLOBAL_RUNNER_REPLICAS=0` | Der Dienst `global-runner` startet nicht. Nur Runbooks und die Codekorrekturen von OneUptime AI nutzen ihn. |
| `MQTT_INGEST_ENABLED=false` | Die MQTT-Listener, an die IoT-Geräte senden, sind ausgeschaltet. |

Sechs Dienste laufen weiterhin: `ingress`, `app`, `probe-1`, `postgres`, `clickhouse` und `valkey`. ClickHouse bleibt, weil Monitore ihre Ergebnisse und Logs darin speichern. Auf Kubernetes setzen Sie `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` und `globalRunner.enabled: false` in Ihren Helm-Values.

**Was es braucht.** Gemessen mit Release 18.3.0 unter Docker Compose, jeder Dienst auf dieselben 4 CPU-Kerne beschränkt, wie auf einem Server mit 4 Kernen. Speicher ist, was `docker stats` meldet, der Mittelwert aus fünf Messungen im Abstand von 30 Sekunden:

| Dienst | Im Ruhezustand | Mit 100 Monitoren |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| Gesamt | 1.964 MiB | 2.006 MiB |

Im Ruhezustand heißt: 10 Minuten, nachdem OneUptime bereit ist, ohne Monitore. Mit 100 Monitoren heißt: 30 Minuten, nachdem 100 Website-Monitore, die jede Minute prüfen, und eine öffentliche Statusseite, die sie zeigt, angelegt wurden. Während OneUptime startet, brauchen die Dienste ein bis zwei Minuten lang mehr: zusammen bis zu 3.639 MiB. Im Ruhezustand nutzte keiner mehr als ein Zehntel eines CPU-Kerns.

Nach diesen 30 Minuten belegten die Daten von PostgreSQL 189 MiB und die von ClickHouse 322 MiB, fast alles davon ClickHouses eigene Protokolle: Die Prüfungen der Monitore belegten weniger als 2 MiB.

Dieses Profil läuft also auf einem Server mit 4 CPU-Kernen und 6 GB Arbeitsspeicher, mit Platz für das System, Docker und ein Update. nginx in `ingress` startet einen Worker pro Kern, auf einem Server mit mehr Kernen braucht es also mehr: etwa 655 MiB bei 32 Kernen.

Eine Sonde prüft mit ihren Standardeinstellungen bis zu 50 Monitore gleichzeitig: 5 Worker (`GLOBAL_PROBE_1_MONITORING_WORKERS`) mit je 10 Monitoren (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). Sie fragt nach weiteren, sobald sie Platz hat, und ist so nicht auf 50 Monitore pro Minute begrenzt: Gemessen mit 252 Website-, API- und Port-Monitoren, die jede Minute prüfen, prüfte sie jeden davon jede Minute. Die Messung oben behielt diese Standardeinstellungen bei: Die Sonde prüfte jeden der 100 Monitore jede Minute. Eine Sonde, die in Rückstand gerät, zeigt das unter OneUptime-Zustand im Admin-Dashboard: Erhöhen Sie eine der beiden Einstellungen in `config.env`, damit sie mehr gleichzeitig prüft.

## Speicherlimits

Auf einem Server, auf dem Docker weniger als 16 GB Arbeitsspeicher hat, gibt `npm start` jedem Dienst ein eigenes Speicherlimit und schreibt es in `config.env`. Eine Lastspitze lässt dann einen Dienst innerhalb seines eigenen Limits arbeiten, statt dem ganzen Server den Speicher zu nehmen. Mit den Shared Buffers von PostgreSQL kommen die Limits zusammen auf etwa vier Fünftel des Speichers, und `npm start` gibt aus, was es gesetzt hat.

| Einstellung | Was sie begrenzt | Anteil am Speicher | Mindestens |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | Den Node.js-Heap von `app`, in MB | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in Bytes | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | Den Node.js-Heap von `probe-1`, in MB | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Den ganzen `probe-1`: seinen Node.js-Prozess und die Browser seiner synthetischen Läufe | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | Den Node.js-Heap von `ingress`, in MB | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | Den Node.js-Heap von `global-runner`, in MB | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` beträgt auf jedem Server, auf dem es gesetzt wird, 2048 MB: Platz für die Sonde und einen synthetischen Lauf von bis zu 1,5 GiB, sodass `probe-1` seine synthetischen Läufe einen nach dem anderen ausführt, was sein Log beim Start meldet. Es zählt nicht zu den vier Fünfteln, denn der Browser eines Laufs, meist 600 bis 900 MiB, belegt seinen Speicher nur, solange der Lauf dauert. Solange `config.env` `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` oder `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` setzt, gibt `npm start` `probe-1` kein Limit und meldet das bei jedem Start: Eine `config.env` aus Release 18.3.0 oder früher setzt sie auf `4` und `1610612736`, also vier Läufe gleichzeitig mit je bis zu 1,5 GiB, die 2048 MB nicht fassen. Leeren Sie beide, damit das Limit gesetzt wird.

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. With 16 GB or more it sets none, and each service keeps its own default. It sets none with the low-RAM overlay either, which limits every container itself. An install from before these settings has `VALKEY_MAX_MEMORY=2gb` in `config.env`, which `npm start` keeps: when it says the limits come to too much of the memory, empty that setting.

`npm start` schreibt außerdem den Speicher, für den es die Limits bemessen hat, als `ONEUPTIME_MEMORY_SIZED_FOR` in `config.env`. Ändert sich der Speicher von Docker um mehr als 5 %, etwa wenn Sie die Größe des Servers ändern, bemisst es jedes Limit neu, das noch den Wert hat, den es geschrieben hat. Mit 16 GB oder mehr und ohne das Scale-Overlay leert es sie, sodass jeder Dienst wieder seinen eigenen Standard nimmt. Es gibt jedes Limit aus, das es geändert hat. Ein Limit, das Sie geändert haben, bleibt so, wie Sie es gesetzt haben; beträgt es weniger als die Hälfte dessen, was `npm start` ihm geben würde, meldet `npm start` das bei jedem Start.

Ein Node.js-Dienst, der mehr als sein Limit braucht, hält mit `JavaScript heap out of memory` in seinen Logs an und startet neu. Startet er immer wieder neu, nennt `npm run doctor` die Einstellung, die Sie erhöhen sollten. ClickHouse lehnt eine Abfrage ab, die es über sein Limit brächte, und ein volles Valkey lehnt Schreibvorgänge ab, die die Absender der Telemetrie wiederholen. `probe-2` nimmt `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, das `npm start` Ihnen überlässt.

Mit dem Scale-Overlay bemisst `npm start` die Limits auf jedem Server, auch mit 16 GB oder mehr, und mit ihnen die Heaps der Dienste `worker`, `critical-worker` und `telemetry-writer` des Overlays. Sein Valkey nimmt `SCALE_VALKEY_MAX_MEMORY`, 4 GB, wenn leer, statt `VALKEY_MAX_MEMORY`, und PostgreSQL 1 GB Shared Buffers. Die anderen erhalten daher kleinere Anteile, einen Heap für jedes Replikat, und ClickHouse nimmt, was von 85 % des Speichers übrig bleibt. Kein Heap erhält mehr als 8096 MB, den eigenen Standard der Images.

| Einstellung | Was sie begrenzt | Anteil am Speicher | Mindestens |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | Den Node.js-Heap von `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | Den Node.js-Heap jedes `worker`, in MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | Den Node.js-Heap jedes `critical-worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | Den Node.js-Heap jedes `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in Bytes | Der Rest von 85 % | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | Den Node.js-Heap von `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Den ganzen `probe-1`: seinen Node.js-Prozess und die Browser seiner synthetischen Läufe | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | Den Node.js-Heap von `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | Den Node.js-Heap jedes `global-runner`, in MB | 1/40 | 384 MB |

Auf einem Server mit 16 GB, auf dem jede Schicht ihre zwei Replikate betreibt, kommen die Limits auf 85 % des Speichers. `probe-1` führt auf einem Server mit 16 GB einen synthetischen Lauf nach dem anderen aus, mit 32 GB zwei gleichzeitig und mit 64 GB vier. Wenn `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` oder `TELEMETRY_WRITER_REPLICAS` mehr Replikate betreibt und die Limits über neun Zehntel des Speichers bringt, nennt `npm start` die Einstellung, die Sie senken sollten. Nehmen Sie das Overlay auf einem Server mit 16 GB oder mehr heraus, leert `npm start` die Limits, die es geschrieben hat.

## Profile für wenig RAM und Skalierung

Zwei Compose-Overlay-Dateien liegen neben `docker-compose.yml`, um OneUptime für knappe Hosts oder Mehrkernserver zu dimensionieren, ohne die Basisdatei zu ändern.

### Low-RAM-Overlay (Server mit 4–8 GB)

Schichten Sie `docker-compose.low-ram.yml` darüber, um den Container-Speicher zu begrenzen, PostgreSQL abzustimmen (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), Valkey (`VALKEY_MAX_MEMORY=256mb`) und ClickHouse-Mark-Caches (`64 MiB` / `32 MiB`) zu deckeln, die Telemetrie-Aufnahme abzuschalten und `global-runner` auszulassen:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

Das Overlay begrenzt `ingress` auf 512 MiB und nginx darin auf zwei Worker statt einem pro Kern, sodass es auf einem Server mit mehr Kernen nicht mehr Speicher braucht. Für eine andere Anzahl setzen Sie `NGINX_WORKER_PROCESSES` in `config.env` und führen den Befehl oben erneut aus: Jeder Worker braucht etwa 7 MiB, und mit vier Workern brauchte `ingress` unter Release 18.3.0 insgesamt 359 MiB.

`npm start`, `npm run update` und die anderen npm-Skripte fügen das Overlay hinzu, solange `config.env` es nennt, mit einer `docker-compose.override.yml` danach, wenn Sie eine haben. `SERVER_PRODUCTS=monitoring-and-status-pages` gibt jedem Projekt die Produkte, für die das Overlay bemessen ist: Monitoring, Statusseiten, Vorfälle und Bereitschaft. Die Aufnahme von Telemetrie bleibt mit dem Overlay aus, was auch immer `SERVER_PRODUCTS` sagt.

Wo Docker weniger als 8 GB hat, fragt das Installationsprogramm, ob dieses Profil laufen soll, und ebenso `npm start` in einem Terminal: Die Antwort landet in `config.env`, und `ONEUPTIME_COMPOSE_OVERLAY=none` hält ein Nein fest, sodass keiner von beiden erneut fragt. Um den vollständigen Stack zu betreiben, setzen Sie `ONEUPTIME_COMPOSE_OVERLAY=none` und `SERVER_PRODUCTS` auf die gewünschten Produkte und führen dann `npm start` aus. Eine `config.env`, die das Overlay in `COMPOSE_FILE` nennt, wie es diese Anleitung früher beschrieb, funktioniert weiter.

### Scale-Overlay und optionale Profile (Server mit 16+ GB)

Schichten Sie `docker-compose.scale.yml` darüber, um die Speicherlimits für PostgreSQL, ClickHouse und Valkey anzuheben und optional eigene `worker`-, `critical-worker`-, `telemetry-writer`- und `pgbouncer`-Schichten über Docker-Compose-Profile abzutrennen:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Tragen Sie diese Zeilen in `config.env` ein, nur mit den Profilen, die Sie verwenden, und deren Einstellungen aus der Tabelle unten, und führen Sie dann `npm start` aus. `npm start` und `npm run update` führen Compose mit `config.env` aus, sodass beide das Overlay und seine Profile beibehalten. `COMPOSE_PROFILES` listet jedes Profil auf, das Sie verwenden: mit dem mitgelieferten ClamAV `COMPOSE_PROFILES=clamav,worker`. Auch eine `docker-compose.override.yml` behalten sie bei: Compose liest sie von selbst nur, solange `COMPOSE_FILE` nicht gesetzt ist, daher fügen sie sie nach den Dateien hinzu, die `COMPOSE_FILE` nennt.

| Profil | Was es hinzufügt | Passende Einstellungen in `config.env` |
| --- | --- | --- |
| `worker` | Dedizierte BullMQ-Queue-Worker (`WORKER_REPLICAS`, Standard `2`). | Setzen Sie `DISABLE_QUEUE_WORKERS=true`, damit `app` nur API/UI/Ingest bedient. |
| `critical-worker` | Worker, die allein die Benachrichtigungen der Bereitschaft und Eskalationen, die Ergebnisse der Sonden, die Auswertungen der Telemetrie-Monitore und die Folgeschritte neuer Vorfälle übernehmen, sodass eine Flut von Telemetrie sie nicht bremsen kann (`CRITICAL_WORKER_REPLICAS`, Standard `2`). | Setzen Sie `WORKER_QUEUES=-critical`, damit `app` und `worker` diese Warteschlangen ihnen überlassen. |
| `telemetry-writer` | ClickHouse-Fan-in-Schreibschicht fester Größe (`TELEMETRY_WRITER_REPLICAS`, Standard `2`). | Setzen Sie `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | PgBouncer-Transaktions-Verbindungspooler auf dem internen Port `6432`. | Setzen Sie `DATABASE_HOST=pgbouncer` und `DATABASE_PORT=6432`. |

`npm start` hält an, bevor es irgendetwas startet, solange `config.env` Arbeit an eine Schicht übergibt, die nicht laufen würde, und sagt, was hinzuzufügen ist: `DISABLE_QUEUE_WORKERS=true` ohne `worker`-Dienst würde die Warteschlangen niemandem überlassen, sodass keine Benachrichtigung gesendet und kein geplanter Job ausgeführt würde, und `WORKER_QUEUES=-critical` ohne `critical-worker`-Dienst würde die Benachrichtigungen der Bereitschaft niemandem überlassen. Läuft eine Schicht auf einem anderen Server, etwa Worker, die sich das Valkey dieses Servers teilen, nennen Sie sie in `config.env`, wie in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

Die `worker`-Container starten nur die Queue-Worker (`APP_ROLE=worker`) und die `telemetry-writer`-Container nur die Telemetrie-Endpunkte (`APP_ROLE=telemetry-writer`): Keiner von beiden bedient die API, die UI oder die Dokumentation oder lauscht auf OTLP über gRPC oder auf MQTT. Damit einer davon auch API, UI und Dokumentation startet, setzen Sie `WORKER_APP_ROLE=all` oder `TELEMETRY_WRITER_APP_ROLE=all` in `config.env`. Die `critical-worker`-Container starten allein die Worker der kritischen Warteschlangen (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), was auch immer `WORKER_QUEUES` in `config.env` den anderen gibt.

Mit dem Overlay bemisst `npm start` das Speicherlimit jedes Dienstes passend zum Server, einschließlich der Heaps von `worker` und `telemetry-writer`, wie der Abschnitt zu den Speicherlimits oben beschreibt.

Sie können die Limits der Datenspeicher auch direkt in `config.env` feinabstimmen, über `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` und den Speicher von Valkey: Unter diesem Overlay ist das `SCALE_VALKEY_MAX_MEMORY` (`4gb`, wenn leer), nicht `VALKEY_MAX_MEMORY`.

With the `pgbouncer` profile, PostgreSQL sees only the connections PgBouncer's pool opens: at most `PGBOUNCER_DEFAULT_POOL_SIZE` (200 by default), capped by `PGBOUNCER_MAX_DB_CONNECTIONS`. Once they are all in use, statements wait in PgBouncer and, after `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 seconds), are refused. **Health > Capacity** reads PgBouncer's pool: once a statement has waited a second in it, or statements wait at two reads a second apart, **PostgreSQL connections** is near its limit and the master admins get an email. A pool that is full with nothing waiting is healthy. Raise `PGBOUNCER_DEFAULT_POOL_SIZE` in `config.env`, within `PGBOUNCER_MAX_DB_CONNECTIONS` (450 by default) and `POSTGRES_MAX_CONNECTIONS` (500 by default), raising those too when it needs more, and run `npm start`. Or give PostgreSQL more CPU, so each statement holds its connection for less time.

Damit das Overlay und seine Profile über `npm start` und `npm run update` hinweg aktiv bleiben, setzen Sie sie in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` und `COMPOSE_PROFILES` mit den Profilen, die Sie betreiben, etwa `worker,pgbouncer`. `config.example.env` listet jede Einstellung auf, die das Overlay liest.

To know whether a server needs the overlay, open **Admin Dashboard → OneUptime Health → Capacity**. Under **Capacity plan**, it holds the telemetry the server took over the last 30 days to the [starting tiers](/docs/installation/sizing#startstufen), and prints the `config.env` lines that run the `medium` profile's tiers, merged with the files and profiles `config.env` already names, then `npm start`.

## Die Daten von OneUptime auf einen eigenen Datenträger legen

PostgreSQL, ClickHouse, Valkey und ClamAV bewahren ihre Daten in Docker-Volumes auf, unter dem Datenverzeichnis von Docker: `/var/lib/docker`, sofern Sie es nicht verlegt haben. Auf den meisten Cloud-Servern liegt es auf dem kleinen Systemdatenträger, selbst wenn ein größerer Datenträger für Daten angehängt ist, sodass OneUptime den Systemdatenträger füllt und den größeren leer lässt. `npm start` warnt, wenn das Datenverzeichnis von Docker auf einem Datenträger unter 100 GB liegt, während ein größerer eingehängt ist, und `npm start` und `npm run doctor` warnen, wenn weniger als ein Fünftel seines Datenträgers frei ist. So sehen Sie, wo Docker seine Daten aufbewahrt und wie viel Platz dieser Datenträger hat:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

Diese Schritte verlegen das Datenverzeichnis von Docker und mit ihm die Daten von OneUptime auf einen Datenträger, der unter `/data` eingehängt ist: Setzen Sie den Einhängepunkt Ihres Datenträgers an seine Stelle. OneUptime ist vom ersten Schritt an nicht erreichbar, bis es wieder startet, und das Kopieren dauert umso länger, je mehr Daten es gibt. Verwendet Docker den Image-Speicher von containerd, bleiben die Images in `/var/lib/containerd` auf dem Systemdatenträger: Die Daten von OneUptime werden trotzdem verlegt. Auf einem neuen Server gibt es nichts zu kopieren: Setzen Sie vor dem ersten `npm start` `data-root`, wie der dritte Schritt beschreibt, und führen Sie dann `sudo systemctl restart docker` aus.

:::steps
### OneUptime und Docker stoppen

Im Ordner `oneuptime`:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Die Daten von Docker auf den Datenträger kopieren

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` behält Eigentümer und Berechtigungen jeder Datei bei: Installieren Sie es zuerst, falls es auf dem Server fehlt. Das alte Datenverzeichnis bleibt umbenannt erhalten, bis OneUptime aus dem neuen läuft.

### Docker darauf verweisen

Setzen Sie `data-root` in `/etc/docker/daemon.json`. Gibt es die Datei nicht, legen Sie sie mit diesem Inhalt an:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

Gibt es sie, fügen Sie die Zeile `data-root` innerhalb ihrer geschweiften Klammern hinzu, mit einem Komma zwischen ihr und der Zeile davor.

### Docker und OneUptime starten

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

Der zweite Befehl gibt `/data/docker` aus. Startet Docker oder OneUptime nicht, stellen Sie den vorherigen Zustand wieder her: Führen Sie `sudo systemctl stop docker docker.socket` aus, entfernen Sie die Zeile `data-root` aus `/etc/docker/daemon.json`, führen Sie `sudo mv /var/lib/docker.old /var/lib/docker` und `sudo systemctl start docker` aus und danach `npm start`.

### Die alte Kopie löschen

Sobald OneUptime Ihre Monitore, Vorfälle und Telemetrie wie zuvor anzeigt:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Den Datenträger vergrößern

Füllt sich der Datenträger, auf dem Docker seine Daten aufbewahrt, kann ein Cloud-Server ihn an Ort und Stelle vergrößern, während OneUptime läuft. Vergrößern Sie den Datenträger in der Konsole Ihres Anbieters und dann seine Partition und sein Dateisystem auf dem Server. So sehen Sie, welche das sind:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

Für ein ext4-Dateisystem auf Partition 1 von `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

Bei XFS vergrößern Sie stattdessen das Dateisystem mit `sudo xfs_growfs` und seinem Einhängepunkt, etwa `sudo xfs_growfs /`. Bei einem Datenträger ohne Partitionen muss nur das Dateisystem vergrößert werden. Mit LVM vergrößern Sie die Partition, dann das physische Volume und das logische Volume mit seinem Dateisystem, etwa mit `sudo pvresize /dev/sda2` und `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` gehört zum Paket `cloud-guest-utils` (`cloud-utils-growpart` auf RHEL-basierten Systemen).

## Run everyday operations

`./oneuptime`, in the folder OneUptime is installed in, runs the everyday operations of a Docker Compose installation. Each one acts on this installation's Compose project only: no command stops or removes the containers, images or volumes of anything else on the server.

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`, `ps`, `stop` and `restart` need only Docker, so they work on a server without Node.js or npm. The other commands run the same scripts as `npm start`, `npm run update` and the rest, with Node.js and without npm, except `upgrade`, which needs npm as `npm run upgrade` does. The npm scripts still work. Give `npm run logs` the service after `--`, as in `npm run logs -- app`: npm warns that `--services=app` will stop working. When `./oneuptime doctor` runs the doctor, its fixes name `./oneuptime` commands.

### Change the address, HTTPS or products

The installer asks for the address people open OneUptime at, how they connect over HTTPS and which products it runs, but only on a new server. `./oneuptime configure` asks the same questions on an installation you already have. Each question shows the current value from `config.env`, which you keep by pressing Enter. It changes only the settings you changed, then starts OneUptime with them. Docker Compose recreates only the containers whose settings changed.

```bash
./oneuptime configure
```

To give the answers without being asked, as in a script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` takes `http`, `letsencrypt` or `proxy` (your own reverse proxy). `--products` takes `everything`, `monitoring-and-status-pages` or `incident-response`. Add `--no-restart` to change `config.env` without starting OneUptime.

To read or change one setting, then start OneUptime with it:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` says which services read the setting, which `./oneuptime start` recreates with it. It refuses a name that no part of OneUptime reads, and names the setting you probably meant.

### Start OneUptime when the server boots

```bash
./oneuptime enable-boot
```

This makes systemd start Docker when the server boots. Docker then starts OneUptime's containers again.

## OneUptime aktualisieren

Sichern Sie zuerst, dann führen Sie aus:

```bash
git checkout release
npm run update
```

`npm run update` übernimmt neue Einstellungen aus `config.example.env` in Ihre `config.env` (Ihre eigenen Werte bleiben), lädt die neuen Images und startet OneUptime neu. Wie `npm start` endet es mit **OneUptime is up!**

Die neuen Einstellungen kommen ans Ende von `config.env`, unter eine Zeile, die das Release nennt, jede mit dem Kommentar aus `config.example.env`, der sie erklärt, und `npm run update` gibt ihre Namen aus. Eine Einstellung, die kein Release mehr liest, bleibt, wo sie ist: `npm run update` nennt sie, sodass Sie ihre Zeile löschen können.

Beim Neustart gibt Docker der App eine Minute zum Beenden. Die App nutzt sie, um die Hintergrundjobs abzuschließen, die sie ausführt, und die Daten zu speichern, die sie hält. Ein Job, der gegen Ende dieser Minute noch läuft, wird angehalten, und die Warteschlange startet ihn nach einigen Minuten erneut.

Die Datenbankmigrationen des neuen Releases laufen beim Start der App, bevor sie antwortet. Die meisten dauern Sekunden. Eine, die einen Index auf einer großen Tabelle aufbaut oder auf eine Sperre wartet, kann viele Minuten dauern. Docker gibt der App 20 Minuten, um bereit zu werden, und startet `ingress`, `probe-1` und `global-runner`, sobald sie es ist. In der Zwischenzeit nennt `npm run doctor` die Migration, die läuft, mit den letzten Zeilen der App, und `/status/ready` der App antwortet mit `503`, ihrem Namen und seit wann. Lassen Sie sie fertig laufen: Ein Neustart der App macht die Migration rückgängig, und der nächste Start führt sie erneut aus. Dauern die Migrationen länger als 20 Minuten, hält `npm run update` mit `dependency failed to start` an, und der Doctor sagt, welche noch läuft. Wenn sie fertig ist, führen Sie `npm start` aus, um den Rest zu starten.

Bevor es lädt, prüft `npm run update`, ob der Datenträger, auf dem Docker seine Images ablegt, Platz für die neuen hat: etwa so viel, wie die OneUptime-Images belegen, die jetzt laufen, und zusätzlich 2 GB für die Datenbanken. Ist weniger frei, hält es an, bevor es etwas ändert, und sagt, wie viel Sie freigeben müssen; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` aktualisiert trotzdem. Sobald das neue Release läuft, entfernt es die Images früherer Releases, die kein Container verwendet, damit sie den Datenträger nicht Update für Update füllen. Es entfernt nur Images von OneUptime und die, die diese Installation ausgeführt hat, nie ein Image, das ein Container verwendet, und nie ein Volume. Um sie zu behalten, führen Sie `npm run update -- --keep-old-images` aus oder setzen `ONEUPTIME_KEEP_OLD_IMAGES=true` in `config.env`. `npm run cleanup` entfernt sie, wann immer Sie es ausführen.

Before it changes anything, `npm run update` asks whether to run `npm run backup`. With the Enterprise Edition's backups set up and scheduled backups on, it has the app that runs back PostgreSQL up instead, when the new release has database migrations to run, and waits for that backup: when it fails, the update stops with its error and changes nothing. With `npm run backup` scheduled every night and nobody at the terminal to answer, as in a cron job, it runs `npm run backup` first, unless the new release has no migration to run. `ONEUPTIME_SKIP_BACKUP=true npm run update` takes no backup at all, and `SKIP_PRE_UPGRADE_BACKUP=true npm run update` none of the Enterprise Edition's.

`npm run upgrade` does all of this, and more: it stops before it changes anything when `npm run doctor` finds something to fix, applies the new release's migrations while the release that runs still serves, so status pages keep answering, and says afterwards what came and what went. See [Upgrade with one command](/docs/installation/upgrading#upgrade-with-one-command).

Der Wechsel auf eine neue Hauptversion (von 13 auf 14, zum Beispiel) kann mehr erfordern: Lesen Sie [OneUptime upgraden](/docs/installation/upgrading), bevor Sie beginnen.

`APP_TAG=release` in `config.env` lädt immer das neueste Release der Community Edition. Um auf einer Version zu bleiben, setzen Sie `APP_TAG` auf ihre Nummer, etwa `14.0.22`. Für die Enterprise Edition lauten die Tags `enterprise-release` und `enterprise-14.0.22`.

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

Um auf ein bestimmtes Release zu wechseln und dort zu bleiben, führen Sie `ONEUPTIME_UPDATE_TO=18.3.0 npm run update` aus: Es checkt die Dateien dieses Releases aus und setzt `APP_TAG` darauf, sodass die Images des Releases mit seinen eigenen Dateien laufen. `npm run update` hält an, bevor es etwas ändert, wenn das Update eine Hauptversion überspringen würde, und gibt diesen Befehl für jede Hauptversion der Reihe nach aus.

On a server with no internet access, `npm run update` takes the release from a bundle that `air-gap.sh` saved on a machine that reaches GitHub and Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` checks it, loads its images and moves the files to it, with no `docker compose pull`. When `npm run update` cannot reach GitHub and has no bundle, it says so and changes nothing. `IMAGE_REGISTRY` in `config.env` pulls every image from your own registry instead of Docker Hub. See [Docker Compose without internet access](/docs/installation/air-gapped#docker-compose).

Eine Einstellung, die noch auf einem Standardwert steht, den ein späteres Release absichtlich geändert hat, ist kein Wert von Ihnen: `npm run update` setzt den neuen Standardwert oder sagt, was sich geändert hat, wo der neue Standardwert ändert, was OneUptime tut, wie [Einstellungen mit geändertem Standardwert](/docs/installation/upgrading#einstellungen-mit-geändertem-standardwert) auflistet. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` behält die Einstellungen, die es nennt.

Before it backs anything up or pulls an image, `npm run update` lists the breaking changes between the release that runs and the one it moves to, with the title each release's notes give them, and at a terminal asks whether to go on, as [Breaking changes between releases](/docs/installation/upgrading#breaking-changes-between-releases) says.

### Move PostgreSQL to a newer major version

A new install runs PostgreSQL 17: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION`, as every install made before it, runs PostgreSQL 15, which reaches its end of life on 11 November 2027: OneUptime Health warns from six months before that day. PostgreSQL does not start on data another major version made, so a new image is not enough: the data moves with a dump and a restore, which `npm run upgrade-postgres` does. Back up first, then run it in the `oneuptime` folder:

```bash
npm run backup
npm run upgrade-postgres
```

It stops OneUptime, dumps the database with PostgreSQL 15 into the backups folder, starts PostgreSQL 17 on a new volume, `oneuptime_postgres-17`, restores the dump into it and counts the rows of every table on both sides. When they match, it sets `POSTGRES_VERSION=17` and `POSTGRES_VOLUME=postgres-17` in `config.env` and starts OneUptime on PostgreSQL 17. When a step fails, it removes the new volume and starts OneUptime again on PostgreSQL 15 and the `oneuptime_postgres` volume, which hold your data as they did.

- OneUptime is down while it runs, for as long as the dump and the restore take.
- The disk needs room for the dump and for a second copy of the database.
- On a server with no way to Docker Hub, load the `postgres:17` image with `docker load` first.
- With a PostgreSQL of your own (`DATABASE_HOST`), it changes nothing: upgrade yours as its provider describes.
- The standalone quickstart has no `npm run upgrade-postgres`: `compose.quickstart.yml` runs PostgreSQL 15.

The `oneuptime_postgres` volume and the dump stay. Once OneUptime works on PostgreSQL 17, remove the volume with `docker volume rm oneuptime_postgres`. After the move, going back to a release from before `POSTGRES_VERSION`, with `npm run rollback` or `ONEUPTIME_UPDATE_TO`, stops with nothing changed: that release would start PostgreSQL 15 on the old volume, without what was written since.

## OneUptime deinstallieren

Stoppen Sie OneUptime und entfernen Sie seine Container und sein Netzwerk:

```bash
npm run down
```

Ihre Daten bleiben in den Volumes `oneuptime_postgres` und `oneuptime_clickhouse`, und der Ordner `oneuptime` behält `config.env` und Ihre Backups. Um auch die Daten zu löschen:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

Löschen Sie anschließend den Ordner `oneuptime`.

> [!CAUTION]
> `--volumes` löscht jeden Monitor, jeden Vorfall, jeden Benutzer und die gesamte Telemetrie endgültig. Sichern Sie zuerst, falls Sie etwas davon noch brauchen könnten.

After `npm run upgrade-postgres`, PostgreSQL's data is in the `oneuptime_postgres-17` volume, and `oneuptime_postgres` keeps the data from before the move until you remove it.

## Den eigenständigen Schnellstart betreiben

Diese Schritte gelten für den [eigenständigen Schnellstart](#eigenständiger-schnellstart-ohne-klonen-ohne-nodejs). Führen Sie sie in dem Ordner aus, der `compose.quickstart.yml` enthält. Zum Anhalten führen Sie `docker compose -f compose.quickstart.yml down` aus: Seine Daten bleiben in seinen Volumes, außer Sie fügen `--volumes` hinzu, was sie endgültig löscht.

### Den Schnellstart aktualisieren

Sichern Sie zuerst. Laden Sie dann beide Dateien erneut in denselben Ordner herunter, in dem Ihre `.env` bleibt, holen Sie die neuen Images und starten Sie sie:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Laden Sie die Datei jedes Mal herunter: Sie enthält die Einstellungen jedes Releases und ihre Standardwerte, die die neuen Images brauchen. Bevor Sie auf eine neue Hauptversion wechseln, lesen Sie [Aktualisierung](/docs/installation/upgrading).

Wie bei `npm run update` laufen die Datenbankmigrationen des neuen Releases beim Start der App: `up -d` wartet bis zu 20 Minuten auf sie und startet `ingress`, `probe-1` und `global-runner`, sobald die App bereit ist. Hält es mit `dependency failed to start` an, während `docker compose -f compose.quickstart.yml logs app` noch `Still applying` sagt, lassen Sie die Migration fertig laufen und führen Sie dann `docker compose -f compose.quickstart.yml up -d` erneut aus.

### Den Schnellstart sichern

PostgreSQL enthält alles, was Sie konfigurieren. Die Schlüssel dazu bewahrt der Schnellstart in seinen Volumes `server-secrets` und `agent-secrets` auf: `ENCRYPTION_SECRET`, das die Passwörter verschlüsselt, die OneUptime speichert, etwa das Ihres SMTP-Servers, das Datenbankpasswort und den Schlüssel der Sonde. Sichern Sie die Datenbank und die Schlüssel zusammen, mit Ihrer `.env`:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Wer `oneuptime-secrets.tar` hat, kann lesen, was der Dump enthält: Bewahren Sie beide außerhalb des Servers auf, wo nur Sie sie lesen können. Die Telemetrie in ClickHouse ist nicht darin enthalten. Sichern Sie jeden Tag, zum Beispiel per cron, und bestätigen Sie dann **Dieser Server wird gesichert** unter Server-Einrichtung im Admin Dashboard.

### Den Schnellstart wiederherstellen

Stellen Sie in einen Schnellstart wieder her, der noch nie gestartet wurde: in einem Ordner auf einem anderen Server oder in einem Ordner mit anderem Namen auf diesem, da Docker Compose die Volumes nach dem Ordner benennt. Legen Sie die beiden Dateien wie unter [Eigenständiger Schnellstart](#eigenständiger-schnellstart-ohne-klonen-ohne-nodejs) dort ab, dazu Ihre `.env`, `oneuptime.dump` und `oneuptime-secrets.tar`, und führen Sie dann aus:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

Die Schlüssel kommen zurück, bevor PostgreSQL erstellt wird. So wird es mit dem alten Datenbankpasswort erstellt, und OneUptime liest, was der alte Server verschlüsselt hat, darunter Ihr SMTP-Passwort. Ein Backup lässt sich auf der Version von OneUptime wiederherstellen, die es erstellt hat, oder auf einer neueren. Um in einen Schnellstart wiederherzustellen, der bereits gestartet wurde, löschen Sie zuerst seine Daten mit `docker compose -f compose.quickstart.yml down --volumes`.

## Ihre Installation prüfen

Wenn etwas nicht funktioniert, führen Sie im Ordner `oneuptime` den Doctor aus:

```bash
npm run doctor
```

Er listet auf, was nicht stimmt, das Wichtigste zuerst, jede Zeile mit der genauen Lösung, und endet mit **Everything looks right.** oder der Zahl der Dinge, die zu beheben sind. Er prüft jeden Container und zeigt für jeden, der nicht läuft, die letzten Zeilen seines Logs, außerdem `config.env`, ob `HOST` diesen Server erreicht und ob ein Proxy davor den Hostnamen und `X-Forwarded-Proto` weitergibt, das Zertifikat, wenn `PROVISION_SSL` an ist, und den freien Speicherplatz. Er fragt auch OneUptime, was es über sich selbst sieht: PostgreSQL, ClickHouse und Valkey, die Migrationen, die Warteschlangen, Telemetrie, die es angenommen und dann verloren hat, und die Zeiten, in denen es am letzten Tag nichts empfangen hat, Telemetrie, die es gerade ablehnt, weil zu viel in seiner Warteschlange wartet, ob die Uhren von PostgreSQL, ClickHouse und Valkey mit seiner eigenen übereinstimmen, die Version und die Einrichtungsschritte des Servers, etwa E-Mail und Sonden. Eine Prüfung von OneUptime, die nicht laufen konnte, zählt nie als bestanden: Eine, deren eigenes Lesen fehlschlug, etwa eine Abfrage, deren Zeit ablief, ist mit ! und dem Grund markiert, und solange eine nicht laufen konnte, endet der Doctor damit, wie viele der Prüfungen des Servers nichts gefunden haben und wie viele nicht laufen konnten, nie mit **Everything looks right.** Jede dieser Prüfungen erhält ein paar Sekunden, sodass OneUptime innerhalb der 10 antwortet, die der Doctor wartet: Eine Datenbank, die Verbindungen annimmt, aber nicht rechtzeitig antwortet, ist mit ✗ als zu langsam markiert, und eine Prüfung, deren Zeit ablief, mit ! als eine, die nicht laufen konnte. Antwortet OneUptime dem Doctor gar nicht, etwa wenn eine Datenbank hängt, ist auch das mit ✗ markiert, mit dem Befehl, der das Log der App zeigt. Mit • markierte Zeilen sind wissenswert, aber kein Fehler, und werden nicht mitgezählt: welche Produkte auf diesem Server abgeschaltet sind und wo das festgelegt wurde, und die Prüfungen, die nicht laufen konnten, weil eine Datenbank, die sie brauchen, nicht antwortet. Ein Name in `SERVER_PRODUCTS`, den OneUptime nicht kennt, ist mit ! markiert, als einen Blick wert. `npm start` endet mit denselben Prüfungen und nennt nur, was Aufmerksamkeit braucht. Der Doctor warnt auch, wenn Docker nicht beim Hochfahren startet, sodass OneUptime nach einem Neustart nicht wieder da wäre, und markiert einen Server mit •, bei dem er das nicht feststellen kann.

Schlägt ein Start fehl, weil Docker Compose einen Container nicht starten konnte oder OneUptime nicht rechtzeitig antwortete, führt `npm start` den Doctor aus, bevor es anhält: Das Letzte auf dem Bildschirm ist, was nicht stimmt, mit der Lösung. Es endet trotzdem mit einem Fehler, sodass auch ein Skript anhält, das `npm start` ausführt. `npm run update` endet mit `npm start`, für ein Update gilt also dasselbe.

Ist OneUptime nicht bereit, fragt der Doctor die App aus ihrem Container heraus, was sie über sich selbst sieht, sodass die Antwort nicht vom Ingress abhängt. Läuft die App nicht, prüft er stattdessen jede Datenbank aus ihrem eigenen Container: ob PostgreSQL das `DATABASE_PASSWORD` aus `config.env` annimmt und, falls nicht, warum, ob Valkey antwortet und wie voll es ist und ob ClickHouse antwortet.

Der freie Speicherplatz wird dort geprüft, wo Docker seine Images aufbewahrt, und aus dem Container jeder Datenbank heraus auf dem Datenträger, auf dem ihr Volume liegt, sodass auch ein Volume auf einem anderen Datenträger und die virtuelle Maschine von Docker Desktop geprüft werden. Ist ein Datenträger fast voll, ist die Lösung `npm run cleanup`, das die Images früherer OneUptime-Releases entfernt, die kein Container verwendet, und nie ein Volume.

Ein Dienst, der jetzt läuft, kann in der Nacht angehalten haben und wieder gestartet sein. Hat ein Container in den letzten 24 Stunden neu gestartet, nennt der Doctor, wie oft, wann er zuletzt startete und wie sein letzter Lauf endete, mit den Zeilen, die er in der Minute davor ausgegeben hat. Wurde er beendet, weil ihm der Speicher ausging, nennt er die Einstellung in `config.env`, die seinen Speicher bemisst. Ein Dienst, der mehr als 90 % des Speicherlimits seines Containers verwendet, ist ebenfalls einen Blick wert, bevor er beendet wird.

Die eigenen Dienste von OneUptime – die App, die Sonden, der Runner und der Ingress – sollten alle dasselbe Release betreiben. Tun sie das nicht, etwa weil eine Sonde auf dem Image von vor `npm run pull` geblieben ist oder eine `docker-compose.override.yml` einem Dienst ein eigenes Image gibt, listet der Doctor das Image, das Release und die Image-ID auf, die jeder betreibt, und sagt, ob `npm start` das in Ordnung bringt. Er meldet es auch, wenn Docker Compose einen von ihnen mit einem anderen Image starten würde als dem, das er betreibt: einem, das seit seinem Start gezogen wurde, oder einem anderen `APP_TAG` in `config.env`.

Um zusätzlich die letzten Fehler jedes Dienstes zu sehen, jeweils mit dem Namen des Dienstes:

```bash
npm run doctor -- --logs
```

Er zeigt die Fehler der letzten Stunde, jeweils mit ihrer Uhrzeit. Um weiter zurückzulesen, geben Sie an, wie weit, etwa `--since 6h` oder `--since 2d`, oder ein Datum, etwa `--since 2026-12-01`. Eine Fehlermeldung in OneUptime, die eine Referenz nennt, nennt auch den Befehl, der sie findet, mit eingesetzter Referenz. Er gibt jede Zeile aus, die die Referenz nennt, mit den Zeilen, die ihr Dienst direkt davor und danach protokolliert hat, aus den letzten 24 Stunden, sofern `--since` nichts anderes sagt:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

Damit der Doctor die Korrekturen vornimmt, die er gefahrlos vornehmen kann, führen Sie ihn mit `--fix` aus:

```bash
npm run doctor -- --fix
```

Zuerst korrigiert er `config.env` so, wie es `npm start` tun würde: Ein Schlüssel oder Datenspeicher-Passwort, das noch auf dem Platzhalter aus `config.example.env` steht, erhält einen eigenen Zufallswert. Er behält die alte Datei als `config.env.bak-<date>-<time>` und schreibt die neue ganz oder gar nicht, sodass ein voller Datenträger sie nie halb geschrieben zurücklässt. Nach seinen Prüfungen nennt er jede weitere Korrektur, die er vornehmen kann, mit ihrem Befehl, und nimmt sie nur vor, wenn Sie mit Ja antworten:

- einen Dienst starten, der angehalten hat oder keinen Container hat;
- die Dienste neu erstellen, die einen Wert verwenden, den er in `config.env` geändert hat;
- die mitgelieferten Sonden auf den Ingress richten, wenn sie einen Port aufrufen, auf dem er nicht veröffentlicht ist;
- wenn ein Datenträger fast voll ist, die Images früherer OneUptime-Versionen entfernen, die kein Container verwendet.

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM profile. For those it says what to do.

Er endet mit dem Exit-Code `1`, wenn etwas mit ✗ Markiertes behoben werden muss, sodass ein Skript ihn ausführen kann. Das Admin Dashboard zeigt oben auf der Seite **OneUptime-Zustand**, was OneUptime über sich selbst sieht, und auf Kubernetes gibt `HelmChart/Public/diagnose.sh` es aus und prüft danach die Adresse, die Ihre Nutzer öffnen, und ihr Zertifikat. Jede Zeile, die OneUptime in seine Logs schreibt, beginnt mit dem Zeitpunkt, zu dem sie geschrieben wurde, in UTC, und ihrer Protokollstufe. Eine Zeile, die beim Beantworten einer Anfrage geschrieben wird, trägt außerdem die Referenz dieser Anfrage, dieselbe, die eine Fehlermeldung der Person zeigt, deren Anfrage fehlschlug: Suchen Sie in den Logs danach, um jede Zeile dieser Anfrage zu finden.

### Aus einem Skript lesen

Für ein Skript, eine geplante Prüfung oder ein Support-Ticket gibt der Doctor seinen Lauf als ein JSON-Dokument aus und endet mit demselben Code wie ohne diese Option:

```bash
npm run --silent doctor -- --json
```

`--silent` hält die eigenen ersten Zeilen von npm aus der Ausgabe heraus. Das Dokument folgt `Scripts/Install/DoctorReport.schema.json` im Ordner `oneuptime`:

| Feld | Was es enthält |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` für `diagnose.sh` auf Kubernetes oder `quickstart-doctor` für den Doctor des eigenständigen Schnellstarts. |
| `version` | Die Version, die OneUptime nach eigener Angabe ausführt, oder `null`, wenn es nicht geantwortet hat. |
| `checkedAt` | Wann der Doctor lief, in UTC. |
| `target` | Was er geprüft hat: `kind` (`docker-compose`, `docker-compose-quickstart` oder `kubernetes`), mit dem Ordner und `HOST`, oder dem Kontext, Namespace, Release und Host. |
| `findings` | Jeder Befund: seine `id`, sein `level` (`fix`, `warn`, `note` oder `ok`), seine `source` (`server` für das, was OneUptime an sich selbst gefunden hat, `host` für die eigenen Prüfungen des Doctors), seine `component`, sein `title`, sein `fix` (oder `null`) und seine `details`. |
| `skipped` | Jede Prüfung, die nicht laufen konnte, mit dem Grund: ihre `id`, `source`, `component`, `title` und `fix`. |
| `summary` | Die Zeile, mit der der Doctor endet. |
| `exitCode` | `0`, `1` oder `2`: der Code, mit dem er endet. |

Die `id` jedes Befunds, etwa `disk-low` oder `setup-email`, bleibt von Version zu Version gleich, was auch immer seine Worte sagen, prüfen Sie also auf sie, nie auf `title`. Die eigenen Befunde von OneUptime behalten die ID, die OneUptime ihnen gibt. Solange `schemaVersion` `1` ist, können Felder und IDs hinzukommen, und keines wird umbenannt oder entfernt.

Für einen Cron-Job, der nur dann eine E-Mail senden soll, wenn etwas nicht stimmt:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix, nor does `--bundle`, whose archive holds the report they do not print. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## OneUptime von außen überwachen

OneUptime benachrichtigt seine Master-Admins, wenn seine E-Mail, seine Sonden oder seine Datenbanken ausfallen, aber es tut das von innen. Wenn der Server anhält oder PostgreSQL, Valkey oder die Hintergrund-Worker anhalten, kann nichts in ihm jemanden benachrichtigen. Überwachen Sie es daher auch von woanders aus: von OneUptime Cloud, von einem zweiten OneUptime oder von einem beliebigen Uptime-Dienst.

### Einen Heartbeat senden

Ein Heartbeat ist eine Anfrage, die OneUptime jede Minute sendet, solange es ihm gut geht: PostgreSQL, ClickHouse und Valkey antworten, und ein Server übernimmt seine Hintergrundjobs. Hört eines davon auf, hören auch die Anfragen auf, und wer sie überwacht, wird benachrichtigt.

1. Erstellen Sie auf OneUptime Cloud oder einem anderen OneUptime [einen Monitor für eingehende Anfragen](/docs/monitor/incoming-request-monitor#einen-monitor-für-eingehende-anfragen-erstellen), der offline geht, wenn keine Anfrage eingeht, wie unter [Warnen, wenn Pings ausbleiben](/docs/monitor/incoming-request-monitor#als-offline-markieren-wenn-10-minuten-kein-heartbeat-kommt-ein-totmannschalter). Kopieren Sie seine Heartbeat-URL.
2. Tragen Sie die URL in `config.env` ein:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Führen Sie `npm start` aus.

Beim eigenständigen Schnellstart tragen Sie dieselbe Zeile in die Datei `.env` neben `compose.quickstart.yml` ein und führen `docker compose -f compose.quickstart.yml up -d` erneut aus.

Jede Anfrage ist ein POST mit der OneUptime-Version, die der Server betreibt, und sonst nichts. Oben auf der Seite **OneUptime-Zustand** im Admin Dashboard steht, wann die letzte gesendet wurde und was die URL geantwortet hat. Ist `SELF_HEARTBEAT_URL` leer, sendet OneUptime keine.

Die Anfragen tragen keinen geheimen Header, erstellen Sie den Monitor daher in einem Projekt, das nicht [bei jeder Anfrage ein Geheimnis verlangt](/docs/monitor/incoming-request-monitor#bei-jeder-anfrage-ein-geheimnis-verlangen): Ein Projekt, das es verlangt, beantwortet sie mit `401`.

### Seine Adresse prüfen

`https://<HOST>/status/health` antwortet mit `200`, solange auf **OneUptime-Zustand** nichts zu beheben ist, und mit `503`, solange etwas zu beheben ist oder OneUptime es nicht feststellen kann. Die Adresse braucht keine Anmeldung und sagt daher nicht mehr als `ok`, `degraded` oder `unknown`. Richten Sie einen HTTP-Monitor darauf. Um jeweils einen Teil zu überwachen:

| Adresse | Antwortet mit `200`, solange Folgendes gilt |
| --- | --- |
| `/status/health` | Auf **OneUptime-Zustand** ist nichts zu beheben. |
| `/status/ready` | Die App ist bereit und erreicht PostgreSQL und Valkey. |
| `/status/database` | PostgreSQL antwortet. |
| `/status/global-cache` | Valkey antwortet. |
| `/status/analytics-database` | ClickHouse antwortet. |

Eine Adresse antwortet nur, solange der Server antwortet: Ist der ganze Server ausgefallen, zeigt das nur das Ausbleiben des Heartbeats. Verwenden Sie beides.

Die Hintergrundjobs von OneUptime prüfen alle 5 Minuten, was es über sich selbst sieht, und bewahren ihre Ergebnisse 90 Tage lang auf. **OneUptime-Zustand** zeigt die letzte Prüfung, mit dem Zeitpunkt, seit dem jedes Problem besteht, und dem, was sich in den letzten 24 Stunden erledigt hat, und seine Seite „Verlauf“ zeigt die letzten 30 Tage: wann jedes Problem begann, wann es sich erledigte und für jeden Tag den Anteil der Prüfungen, die nichts zu beheben fanden. Der Verlauf zeigt auch, was sich auf dem Server geändert hat: jeden gestarteten `app`- oder `worker`-Prozess mit der Version, die er betreibt, jeden Versionswechsel, jeden Migrationslauf und jedes Speichern der Servereinstellungen, mit den Namen der Einstellungen und wer sie gespeichert hat, nie mit ihren Werten. Ein Problem, das innerhalb von 2 Stunden nach einem Versionswechsel, einer Änderung der Einstellungen oder einem Migrationslauf begann, wird zusammen damit angezeigt. Ist die letzte Prüfung älter als 15 Minuten, sagen beide Seiten das: Prüfen Sie, ob der Dienst `app` oder der Dienst `worker` des Scale-Overlays läuft. „Erneut prüfen“ auf der Seite, `npm run doctor` und `diagnose.sh` prüfen immer sofort.

Beim Start wartet die App auf PostgreSQL, Valkey und ClickHouse, bis jeder davon antwortet, statt neu zu starten. Bei jedem neuen Versuch schreibt sie in ihr Log, auf welchen sie wartet, warum und was Sie prüfen sollten. Der Doctor zeigt dieselbe Ursache:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Beheben Sie, was die Zeile nennt, und führen Sie dann `npm start` aus. Soll die App stattdessen nach einer bestimmten Zeit aufhören, setzen Sie `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` auf diese Zeit in Millisekunden.

Ein Fehler, den der Code der App nicht abfängt, beendet die App, und Docker startet sie neu: Die App kann nicht wissen, was der Fehler halb fertig zurückgelassen hat. Bevor sie endet, nimmt sie sich bis zu 10 Sekunden, um abzuschließen, was sie kann. Ihr Log enthält dann eine Zeile, die mit `Uncaught exception` beginnt und sagt, wo im Code der Fehler auftrat. `npm run doctor -- --logs` zeigt sie. Soll die App nach einem solchen Fehler stattdessen weiterlaufen, setzen Sie `EXIT_ON_UNCAUGHT_EXCEPTION=false` in `config.env`.

## Fehlerbehebung

Beginnen Sie mit `npm run doctor`: Es nennt die meisten der folgenden Probleme mit ihrer Lösung.

When you ask for help, in a GitHub issue or at [oneuptime.com/support](https://oneuptime.com/support), attach the one archive `npm run doctor -- --bundle` writes in the `oneuptime` folder, `oneuptime-support-<host>-<UTC time>.tar.gz`. It holds what the doctor says, `docker compose ps`, each container's state from `docker inspect`, the last 1,000 lines of each service's log, `config.env` with each secret's value replaced by `[redacted]`, and the versions of OneUptime, Docker and the images; when OneUptime answers, its own support bundle and checks too. It is written while OneUptime is down as well, only you can read it, and it is sent nowhere: you attach it yourself. The logs can still name your users and what they monitor, so read it before you share it.

:::details npm start hält an, bevor es OneUptime startet
`npm start` prüft zuerst den Server und hält bei allem an, was OneUptime am Funktionieren hindern würde: Docker oder sein Compose-Plugin fehlt, Docker läuft nicht oder ist für Ihren Benutzer nicht erreichbar, ein anderes Programm belegt einen Port, oder `HOST` ist eine Adresse, die kein Browser öffnen kann. Jede mit ✗ markierte Zeile sagt, was zu ändern ist. Ändern Sie es und führen Sie dann `npm start` erneut aus. Liegt eine Prüfung bei Ihrem Server falsch, starten Sie ohne die Prüfungen:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details Docker meldet "permission denied", wenn Sie npm start ausführen
Ihr Benutzer erreicht den Docker-Daemon nicht. Fügen Sie ihn der Gruppe `docker` hinzu, melden Sie sich dann ab und wieder an:

```bash
sudo usermod -aG docker $USER
```
:::

:::details Der Ingress kann nicht starten, weil Port 80 oder 443 belegt ist
Ein anderes Programm auf dem Server, oft ein Webserver, belegt den Port. `npm start` prüft die Ports, bevor es irgendetwas startet, und nennt den Container, der einen belegt, wenn Docker ihn ausführt. Stoppen Sie dieses Programm, oder verlegen Sie den Ingress auf andere Ports und schalten Sie das Programm vor OneUptime, wie unter [Einen eigenen Reverse Proxy verwenden](#einen-eigenen-reverse-proxy-verwenden) beschrieben.
:::

:::details npm start endet mit "Maximum retries reached"
`npm start` führt den Doctor aus, wenn es so endet, und gibt unter der Meldung aus, was er findet: den Dienst, der nicht bereit ist, die letzten Zeilen seines Logs und die Lösung. Um ihn erneut auszuführen, im Ordner `oneuptime`:

```bash
npm run doctor
```

Die Prüfung am Ende von `npm start` hat aufgegeben, bevor OneUptime antwortete. Der erste Start kann länger dauern, als die Prüfung wartet, während Images heruntergeladen und die Datenbanken angelegt werden. Ebenso ein Upgrade, während die Datenbankmigrationen laufen: Das Log der App nennt, welche gerade läuft, alle 30 Sekunden, solange eine lange läuft, und ob sie auf eine Sperre wartet. Lassen Sie sie fertig werden, denn ein Neustart von OneUptime rollt die laufende Migration zurück, und der nächste Start führt sie erneut aus. Sehen Sie nach, was läuft, und lesen Sie die Logs:

```bash
npm run ps
npm run logs
```

Sobald jeder Container läuft, führen Sie die Prüfung mit `npm run status-check` erneut aus. Sie prüft den Ingress dort, wo `ONEUPTIME_HTTP_PORT` ihn veröffentlicht, mit Adresse und Port, etwa `127.0.0.1:8080`, und unter dem Hostnamen `localhost`, wie ein Browser auf dem Server. Mit `PROVISION_SSL=true` prüft sie außerdem `HOST` über HTTPS, dort, wo `STATUS_PAGE_HTTPS_PORT` den Ingress veröffentlicht.
:::

:::details Der Browser zeigt "OneUptime ist für diese Adresse nicht eingerichtet"
Sie haben OneUptime unter einer anderen Adresse als seinem `HOST` geöffnet, etwa unter der IP-Adresse des Servers, während `HOST` noch `localhost` ist. Die Seite zeigt die `HOST`-Zeile für die geöffnete Adresse, mit einer Schaltfläche, die sie kopiert: Fügen Sie diese Zeile in `config.env` ein und führen Sie dann `npm start` aus. Haben Sie die Adresse in `HOST` geöffnet und sagt die Seite, dass Ihr Proxy sie nicht weitergegeben hat, stellen Sie den Proxy so ein, dass er den Hostnamen weitergibt, den der Browser angefragt hat: Caddy tut das standardmäßig, Nginx mit `proxy_set_header Host $host;` und Apache mit `ProxyPreserveHost On`.
:::

:::details Manche Seiten laden, aber Live-Updates oder Uploads schlagen fehl
Öffnen Sie OneUptime unter der Adresse in `HOST`. Der Ingress leitet Anfragen nach Hostnamen weiter: Nur `HOST` und `localhost` erreichen die gesamte Anwendung, und jeder andere Name, etwa die IP-Adresse des Servers, wird als Domain einer Statusseite behandelt. Setzen Sie `HOST` auf den Namen, den die Leute verwenden, und führen Sie dann `npm start` aus.
:::

:::details Registrierung oder Anmeldung schlägt mit "Page not found" fehl
Die Registrierungsseite lädt, aber die Registrierung schlägt mit `Page not found - /identity/signup` fehl und die Anmeldung mit `Page not found - /identity/login`. Die Anfrage hat OneUptime unter einem anderen Hostnamen als `HOST` erreicht, deshalb hat der Ingress sie wie die eigene Domain einer Statusseite weitergeleitet, unter der Registrierung und Anmeldung von OneUptime selbst nicht bereitstehen. Prüfen Sie beides:

- `HOST` ist die Adresse, die die Leute öffnen, mit ihrem Port, falls sie einen verwenden, etwa `oneuptime.example.com:8080`. Führen Sie nach der Änderung `npm start` aus.
- Ein Proxy vor OneUptime gibt den Hostnamen weiter, den der Browser angefragt hat. Caddy tut das standardmäßig, Nginx mit `proxy_set_header Host $host;` wie unter [Einen eigenen Reverse Proxy verwenden](#einen-eigenen-reverse-proxy-verwenden) und Apache mit `ProxyPreserveHost On`.
:::

:::details Der Browser warnt vor dem Zertifikat, nachdem Sie PROVISION_SSL gesetzt haben
Bis Let's Encrypt das Zertifikat ausstellt, liefert der Ingress ein vorläufiges selbstsigniertes aus. Bleibt die Warnung länger als ein paar Minuten bestehen, prüfen Sie Folgendes:

- `HOST` ist ein Domainname, keine IP-Adresse und nicht `localhost`.
- Der DNS-Eintrag der Domain zeigt auf diesen Server.
- Port 80 ist aus dem Internet erreichbar, damit Let's Encrypt die Domain validieren kann.

Schlägt eine Bestellung fehl, protokolliert die App einen Fehler, der mit `CoreSSL:EnsurePrimaryHostCertificate` beginnt, gefolgt in derselben Zeile vom eigenen Grund von Let's Encrypt und davon, was zu tun ist:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details Die mitgelieferte Sonde zeigt Getrennt, nachdem Sie den Port des Ingress verlegt haben
Das Admin Dashboard listet die Sonde unter **Einstellungen > Für alle Projekte > Globale Sonden**. Sie erreicht OneUptime unter `GLOBAL_PROBE_1_ONEUPTIME_URL`, standardmäßig `http://localhost` (Port 80). `npm start` setzt diese URL auf den Port des Ingress, solange sie auf `localhost` zeigt. Haben Sie sie auf eine andere Adresse gesetzt oder OneUptime mit der Docker CLI gestartet, setzen Sie sie auf den neuen Port des Ingress, zum Beispiel `http://localhost:8080`, und starten Sie OneUptime neu.
:::

:::details OneUptime Health says PostgreSQL queries wait for a lock
**OneUptime Health** counts the queries that have waited more than 30 seconds for a lock, and names the session holding it: its process ID, application, user, address and state, such as `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Five such waits are something to fix, and one that has waited more than 5 minutes is worth a look. A wait for one of OneUptime's own advisory locks never counts: a replica waits for one while another runs the migrations, and writes held to a project's limits take turns on purpose.

The usual cause is a session left in a transaction, such as a `psql` left open after `BEGIN`. End it with the process ID the finding names. Its open transaction is rolled back:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Never end a session that runs a migration: the finding says when the session holding the lock runs one of OneUptime's, and the queries carry on once it is done.
:::

:::details OneUptime Health says a PostgreSQL transaction has been open for hours
OneUptime's own sessions cannot hold a transaction open for long. Another client of its database can: a `psql` left open after `BEGIN`, a long `pg_dump`, a reporting tool, a prepared transaction nobody committed, or a replication slot whose standby or consumer fell behind. Vacuum cannot remove a row such a transaction may still see, so tables and their indexes grow and queries slow down.

**OneUptime Health** names what has held a transaction open for more than an hour: the session, with its process ID, application, user, address and state; the prepared transaction, with its gid; or the replication slot. Past 6 hours, or once it holds vacuum back by more than 100 million transaction IDs, it is something to fix. A backup or a restore, such as `npm run backup`'s `pg_dump`, is said to be one: let it finish unless it is stuck. Never end a session that runs a OneUptime migration.

End a session with the process ID the finding names. Its open transaction is rolled back:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime Health also names a table with more than a million dead rows, over a fifth of its live rows, that vacuum has not cleaned for a day. Once nothing holds vacuum back, vacuum the table the finding names:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

If it happens again, check that autovacuum is on, for PostgreSQL and for that table.
:::

:::details OneUptime Health says PostgreSQL, ClickHouse or Valkey does not answer
**OneUptime Health** says why, with the first line of the error: the connection was refused, the host name does not resolve, TLS failed, authentication failed, the database does not exist, the datastore has all the clients it allows, it is still starting, or it cannot write to its disk. The fix names the settings in `config.env` to change, such as `DATABASE_PASSWORD` for a wrong PostgreSQL password, then `npm start`. A password or a connection string in the error is never shown.

PostgreSQL can answer while OneUptime's queries fail: every connection of OneUptime's own pool is held, by slow or blocked queries, so each query waits for one and fails. OneUptime Health then opens one connection of its own, outside the pool, and says the pool is full while PostgreSQL answers. Its PostgreSQL lock waits and long transactions name the sessions in the way: end those first. A pool that was full as the check began and as it ended, with queries waiting, is worth a look even while its queries still get through.

Each container's pool holds `DATABASE_MAX_OPEN_CONNECTIONS` connections, 50 by default. If OneUptime needs more, raise it in `config.env` within PostgreSQL's `max_connections` (`POSTGRES_MAX_CONNECTIONS`, 500 by default), with room for every container's pool, then run `npm start`.
:::

:::details PostgreSQL's disk is filling up
The bundled PostgreSQL keeps its data in the `postgres` volume, on the server's own disk, which the ClickHouse disk check already watches. When PostgreSQL has a disk of its own, set `POSTGRES_VOLUME_SIZE_BYTES` in `config.env` to its size (`500G`, `500Gi`, or bytes) and run `npm start`: **OneUptime Health** then says how full it is, counting every database and the WAL, worth a look from 80% used and something to fix from 90%, and **Health > Capacity** emails the master admins too. Set it again when you grow the disk.

A replication slot that nothing uses - a standby that was removed, a backup or change-data-capture tool that stopped - keeps every WAL segment since it was last used. OneUptime Health names one that keeps more than 1 GB, with the command that drops it. Drop it only when nothing needs it any more:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

When PostgreSQL refuses a write because its disk is full, OneUptime Health says so for 10 minutes after the last one, whether or not the size is set, and, once PostgreSQL no longer answers, says that its disk stopped it.
:::

:::details Sie brauchen die DEBUG-Zeilen eines Dienstes
Öffnen Sie im Admin Dashboard **OneUptime-Zustand > Diagnoseprotokolle** und erhöhen Sie die Protokollstufe eines Dienstes: der App, des Workers (mit ihm die kritischen Worker), des Telemetrie-Writers, der globalen Sonden oder des globalen Runners. Wählen Sie eine Stufe und wie lange: 15 Minuten, 1 Stunde oder 4 Stunden. Nichts startet neu, sodass das, was Sie debuggen, so bleibt, wie es ist. Die App, der Worker und der Telemetrie-Writer protokollieren innerhalb von 10 Sekunden auf dieser Stufe; die mitgelieferten Sonden und der globale Runner ab ihrer nächsten Rückmeldung, innerhalb einer Minute. Jeder kehrt von selbst zu `LOG_LEVEL` zurück, wenn die Zeit um ist oder wenn Sie **Jetzt zurück zu LOG_LEVEL** wählen. **Instanzprotokolle** hält fest, wer welche Stufe erhöht hat und wann sie zurückging. DEBUG-Zeilen können sensible Daten enthalten, erhöhen Sie die Stufe daher nur so lange, wie Sie sie brauchen.

Um einen Dienst dauerhaft auf einer eigenen Stufe zu halten, setzen Sie seine Variable in `config.env` und führen `npm start` aus: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` oder `GLOBAL_RUNNER_LOG_LEVEL` und mit `docker-compose.scale.yml` `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` und `TELEMETRY_WRITER_LOG_LEVEL`. Ist sie leer, folgt jeder `LOG_LEVEL`.
:::

:::details Eine Fehlermeldung nennt eine Referenz
Die Referenz, etwa `1a2b3c4d`, ist der Anfang der ID der Anfrage, die fehlgeschlagen ist, und die Antwort von OneUptime auf diese Anfrage nennt die ganze ID in ihrem Header `X-Request-Id`. Der Ingress und die App schreiben die ID beide in ihre Zeilen zu der Anfrage: der Ingress am Ende seiner Zugriffszeile, als `req=` und die ID, und die App nach Uhrzeit und Stufe jeder Zeile, die sie beim Beantworten schreibt, als `[ref 1a2b3c4d]`. Die App schreibt einen Fehler mit seinem Stack in eine eigene Zeile, die die Referenz nennt, sodass eine Suche in beiden Logs nach der Referenz zeigt, was wo fehlgeschlagen ist:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

Mit `LOG_FORMAT=json` enthält jede Zeile der App die Referenz in ihrem Feld `reference` und die ganze ID in `requestId`.

Ein Proxy vor OneUptime kann eine eigene ID in `X-Request-Id` senden, damit seine Logs dieselbe Anfrage nennen. OneUptime behält eine ID, die mit acht Hexadezimalziffern beginnt und mit bis zu 120 Buchstaben, Ziffern, Punkten, Bindestrichen, Unterstrichen oder Doppelpunkten weitergeht, etwa eine UUID, und ersetzt jede andere ID durch eine eigene.
:::

## Nächste Schritte

:::cards
- [Den Server fertig einrichten](/docs/installation/self-hosting-guide#den-server-fertig-einrichten): E-Mail, dann SMS und Anrufe, jeweils mit einem Test.
- [Schnellstart](/docs/introduction/quickstart): Ihr erster Monitor, Ihre erste Bereitschaftsrichtlinie und Ihre erste Statusseite.
- [OneUptime upgraden](/docs/installation/upgrading): Was jede Hauptversion von Ihnen braucht.
- [Self-Hosted-Architektur](/docs/self-hosted/architecture): Wie die Komponenten zusammenspielen.
:::

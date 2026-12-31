# Docker Compose

Betreiben Sie mit Docker Compose eine vollständige, kostenlose OneUptime-Instanz auf einem einzigen Linux-Server. Diese Seite führt Sie von einem frischen Server zu einer laufenden Instanz und behandelt danach HTTPS, die Absicherung für den Produktivbetrieb, Backups, Updates und das Entfernen. Um stattdessen am Code von OneUptime selbst zu arbeiten, siehe [Lokale Entwicklung](/docs/installation/local-development).

:::cards
- [OneUptime installieren](#oneuptime-installieren): Von einem frischen Server zu Ihrem ersten Konto in fünf Schritten.
- [HTTPS einrichten](#https-einrichten): OneUptime ein Zertifikat holen lassen oder einen eigenen Proxy davorschalten.
- [Checkliste für den Produktivbetrieb](#checkliste-für-den-produktivbetrieb): Was vor echtem Verkehr geklärt sein sollte.
- [OneUptime aktualisieren](#oneuptime-aktualisieren): Auf das neueste Release wechseln.
:::

## So funktioniert es

Docker Compose betreibt jeden Teil von OneUptime als Container auf Ihrem Server. Der gesamte Verkehr kommt über den Container `ingress` herein, der ihn an die `app` weiterleitet. Die App speichert ihre Daten in PostgreSQL und ClickHouse. Eine mitgelieferte Sonde führt die Prüfungen Ihrer Monitore aus und meldet die Ergebnisse über den Ingress zurück.

```mermaid title="Die Bereitstellung mit Docker Compose"
flowchart TB
    Users["Nutzer und Agents"]
    Proxy["Ihr Reverse<br/>Proxy, optional"]
    Targets["Überwachte Websites"]
    subgraph Server["Ihr Server"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["Datenspeicher"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"ohne Proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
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
| `browser-runner` | `oneuptime/browser-runner` | Die Browser, in denen `probe-1` synthetische Monitore ausführt: Chromium und Firefox. Nur `probe-1` erreicht ihn. Eine Sonde, die Sie selbst betreiben, braucht einen eigenen: siehe [Synthetische Monitore ausführen](/docs/probe/custom-probe#synthetische-monitore-ausführen). |
| `global-runner` | `oneuptime/runner` | Der mitgelieferte globale Runner, der die JavaScript-Schritte von Runbooks und die Codekorrekturen von OneUptime AI für jedes Projekt ausführt. |
| `postgres` | `postgres:17` | Konfiguration und Zustand: Monitore, Vorfälle, Benutzer. Gespeichert im Volume `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | Telemetrie: Logs, Metriken, Traces und Exceptions. Gespeichert im Volume `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Ein Cache, den sich mehrere OneUptime-Server teilen. Eine einzelne `app` hält ihren Cache im eigenen Prozess, daher startet dieser Dienst nicht von selbst: Das Profil `ha` in `COMPOSE_PROFILES` startet ihn, ebenso jedes Profil des Scale-Overlays. |

Eine neue Installation betreibt `postgres:17`: `npm start` setzt `POSTGRES_VERSION=17` in `config.env`, bevor PostgreSQL zum ersten Mal startet. Eine Installation, deren `config.env` kein `POSTGRES_VERSION` hat, betreibt `postgres:15`, bis `npm run upgrade-postgres` sie auf PostgreSQL 17 und das Volume `postgres-17` umzieht, wie [PostgreSQL auf eine neuere Hauptversion bringen](#postgresql-auf-eine-neuere-hauptversion-bringen) beschreibt. Der eigenständige Schnellstart betreibt `postgres:15`.

Ohne Valkey hält die `app` im eigenen Speicher, was sonst Valkey hielte. Beim Anhalten schreibt sie es in PostgreSQL, sodass beim Neustarten oder Aktualisieren von OneUptime nichts verloren geht. Wird sie abgeschossen oder fällt ihr Server aus, werden trotzdem alle alarmiert, die sie gerade alarmieren wollte: Verloren gehen nur die letzten Sekunden einiger Zählungen, und wer sich in diesem Moment anmeldete, beginnt von vorn. Geben Sie OneUptime später ein Valkey oder schalten Sie es wieder ab, zieht das Gezählte mit um, und was nicht verloren gehen darf, bleibt in PostgreSQL.

> [!NOTE]
> Um den Dienst `valkey` zu betreiben, nehmen Sie `ha` in `COMPOSE_PROFILES` auf und setzen `VALKEY_HOST=valkey` in `config.env`. Er betreibt [Valkey](https://valkey.io), den BSD-lizenzierten Fork von Redis 7.2, konfiguriert über die Einstellungen `VALKEY_*`. Jeder Server mit Redis-Protokoll funktioniert: Richten Sie `VALKEY_HOST` auf ein verwaltetes Redis, wenn Sie das bevorzugen. Bis 13.0.0 hießen diese Einstellungen `REDIS_*`; die alten Namen werden weiterhin gelesen, und der Container antwortet weiterhin auf den Hostnamen `redis`. Eine ältere `config.env` braucht keine Änderungen: Nennt ihr `VALKEY_HOST` oder `REDIS_HOST` den Dienst `valkey` und nichts startet ihn, leert `npm start` die Einstellung und sagt es.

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
- **Ports 80, 443 und 4317** frei auf dem Server. Die folgende Tabelle listet jeden Port auf, den OneUptime auf dem Host nutzt.

| Host-Port | Genutzt von | Einstellung | Wofür er dient |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | Das Dashboard, die API, die Telemetrieaufnahme und die Validierung durch Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS für Ihre Instanz, wenn OneUptime das Zertifikat verwaltet, und für Statusseiten und Dashboards auf eigenen Domains. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP über gRPC ohne TLS, von OpenTelemetry-Exportern und von Ihrem eigenen Proxy. Lassen Sie die Einstellung leer, um ihn zu schließen. Siehe [OTLP über gRPC senden](#otlp-über-grpc-senden). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Lässt `npm run backup` und `restore.sh` PostgreSQL vom Server selbst aus erreichen. Er ist nur auf `127.0.0.1` veröffentlicht. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | Der eigene Server der Sonde. Nichts außerhalb des Servers braucht ihn. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | Hier übergibt ihm `probe-1` die synthetischen Prüfungen, nur auf `127.0.0.1`. Belegt ein anderes Programm den Port, sagt `npm start` das: Setzen Sie hier einen freien Port. |
| 5140, UDP und TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Syslog von Ihren Netzwerkgeräten. Siehe [Netzwerkereignisse](/docs/monitor/network-events). |
| 2055, 4739 und 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX und sFlow von Ihren Netzwerkgeräten. Siehe [Netzwerkverkehr](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP-Traps. Belegt ein anderes Programm auf dem Server den Port, setzen Sie einen Port über 1024, etwa `1162`, und senden Sie die Traps Ihrer Geräte dorthin. Siehe [Netzwerkgeräte-Überwachung](/docs/monitor/network-device-monitor). |

`probe-1` nutzt das Netzwerk des Hosts und lauscht daher auf jeder Adresse des Servers auf Syslog, Flow-Datensätze und SNMP-Traps. Lassen Sie nur Ihre Netzwerkgeräte diese Ports durch Ihre Firewall erreichen. Um einen Empfänger zu schließen, setzen Sie seine Einstellung in `config.env` auf `false` und führen `npm start` aus: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (alle drei Flow-Ports) oder `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. Ein auf `0` gesetzter Flow-Port schließt nur diesen Port. Das Low-RAM-Overlay, `docker-compose.low-ram.yml`, lässt den Syslog-Empfänger und den Flow-Collector ausgeschaltet.

Diese Ports müssen nicht frei sein. Belegt ein anderes Programm einen davon, bleibt dieser Empfänger aus, und der Rest von OneUptime läuft. Das Log der Sonde sagt, welchen Port sie nicht öffnen konnte, und `npm run doctor` nennt die Einstellung, die ihn verlegt.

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
- Die Low-RAM- und Scale-Overlays.
- OTLP über gRPC auf Port 4317, den die vollständige Installation öffnet: Der Schnellstart öffnet ihn nur, solange `.env` `ONEUPTIME_OTLP_GRPC_PORT` setzt, wie der Kopf der Datei zeigt.

Wenn Docker mit dem Compose-v2-Plugin bereits installiert ist und Sie OneUptime starten möchten, ohne das Repository zu klonen oder Node.js auf dem Host zu installieren, laden Sie die eigenständige Datei `compose.quickstart.yml` mit dem seccomp-Profil der Sonde daneben herunter und starten sie in diesem Ordner:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Beim ersten Start erzeugt `init-secrets` zufällige 256-Bit-Secrets in persistenten Docker-Volumes, sodass Neustarts sie automatisch wiederverwenden, und die ClickHouse-Konfiguration ist direkt in die Compose-Datei eingebettet. Der Dienst `browser-runner` führt die Browser Ihrer synthetischen Monitore so abgeschottet aus wie in der vollständigen Installation, mit dem seccomp-Profil in `compose.quickstart.seccomp.json`: Behalten Sie die Datei im selben Ordner, sonst hält der Start an, bevor er etwas ändert.

Um einen eigenen `HOST`, HTTPS, Ports, E-Mail oder eigene Secrets festzulegen, legen Sie eine reguläre `.env`-Datei neben `compose.quickstart.yml` ab und führen `docker compose -f compose.quickstart.yml up -d` erneut aus. Jede Einstellung, die [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) für die App, den Ingress, die Sonde und den Runner hat, funktioniert dort, mit demselben Standardwert wie in der vollständigen Installation. Setzen Sie einen Wert, der ein `$` oder ein `#` enthält, in einfache Anführungszeichen, etwa `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: Ohne sie liest Compose das `$` als Beginn einer Variablen und das `#` als Beginn eines Kommentars.

Legen Sie dann das Admin-Konto mit dem Registrierungslink an, den die App in ihr Log schreibt, sobald sie läuft: Nur dieser Link, der das Einrichtungstoken des Servers enthält, kann das erste Konto anlegen. So finden Sie ihn:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Wenn etwas nicht funktioniert, führen Sie den Doctor des Schnellstarts neben `compose.quickstart.yml` aus. Er läuft auf dem eigenen Image von OneUptime, im Netzwerk des Schnellstarts, und braucht daher weder das Repository noch Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

Er prüft, ob PostgreSQL und ClickHouse antworten (und Valkey, wenn `.env` eines nennt) und ob die App bereit ist, fragt OneUptime, was es an sich selbst sieht, wie `npm run doctor`, und listet auf, was falsch ist, das Schlimmste zuerst, jeweils mit der Behebung, dann, was wissenswert, aber kein Fehler ist, mit • markiert, etwa welche Produkte abgeschaltet sind. Er endet mit `1`, wenn etwas mit ✗ Markiertes behoben werden muss, und nimmt `--json` und `--quiet` wie `npm run doctor` an. Die Container selbst sieht er nicht und sagt, dass Sie dafür `docker compose -f compose.quickstart.yml ps` ausführen sollen, es sei denn, Sie geben ihm für diesen Lauf den Docker-Socket, schreibgeschützt:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Eigenständigen Schnellstart auf Unraid mit Compose Manager ausführen
Installieren Sie Compose Manager (oder Compose Manager Plus) über den Tab Apps in Unraid und legen Sie anschließend persistente Ordner auf einer SSD- oder Cache-gestützten `appdata`-Freigabe an, damit PostgreSQL, ClickHouse und die erzeugten Secrets außerhalb von `docker.img` liegen:

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

Öffnen Sie in Unraid Docker, klicken Sie auf Add Stack und nennen Sie den Stack `oneuptime`. Fügen Sie `https://oneuptime.com/compose.quickstart.yml` im Tab Compose ein und ersetzen Sie den Block `volumes:` am Ende durch diesen: Die Daten und die Secrets kommen in diese Ordner, und die übrigen Volumes bleiben in `docker.img`:

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

Der Stack braucht außerdem `compose.quickstart.seccomp.json`, das Sicherheitsprofil für die Browser der Sonde, neben seiner Compose-Datei: Ohne diese Datei startet nichts. Laden Sie sie im Terminal von Unraid in den Ordner des Stacks herunter (dies ist der Ordner eines Stacks mit dem Namen `oneuptime`; haben Sie einen anderen Namen oder Ordner gewählt, nehmen Sie diesen):

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

Die WebGUI von Unraid belegt die Ports 80 und 443. Legen Sie OneUptime daher im Tab ENV auf andere Ports und setzen Sie `HOST` auf Ihre Unraid-Adresse samt Port (oder schalten Sie Ihren Reverse-Proxy davor mit `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` und `TRUSTED_PROXY_HOPS=2`):

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

In `compose.quickstart.yml` erreicht `probe-1` den Dienst `ingress` über das interne Bridge-Netzwerk `oneuptime`, sodass das Ändern der Host-Ports die mitgelieferte Sonde nicht trennt. Klicken Sie auf Compose Up und öffnen Sie `http://192.168.1.50:8080`.
:::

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

`config.env` wird jedes Passwort und jeden Schlüssel Ihrer Installation enthalten. `npm start` macht die Datei nur für Sie les- und schreibbar (Modus `600`), bevor es sie hineinschreibt, und warnt vor einer `config.env`, die andere Benutzer des Servers lesen können. Siehe [Geheimnisse in Ihrem Geheimnisspeicher aufbewahren](/docs/self-hosted/hardening#geheimnisse-in-ihrem-geheimnisspeicher-aufbewahren).

`config.example.env` listet die Einstellungen auf, die die meisten Installationen ändern. Jede andere Einstellung, die der Server von OneUptime liest, funktioniert ebenfalls in `config.env`, etwa `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` für das Ratenlimit der Anmeldung: `npm start` gibt sie an OneUptime weiter, und eine Einstellung, die Sie nicht setzen, behält ihren Standardwert.

Die [Einstellungsreferenz](/docs/self-hosted/settings-reference) listet jede Einstellung auf, mit ihrem Standardwert und dem Wert des Helm-Charts, der sie setzt.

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

Ein einfaches `docker compose` liest `.env`, nicht `config.env`. Um es ohne `WithConfig.sh` auszuführen, verknüpfen Sie die eine Datei einmal mit der anderen: `ln -s config.env .env`. Das Low-RAM-Overlay (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`) fügt es auch dann nicht hinzu, und Variablen, die Ihre Shell exportiert, haben Vorrang vor denen in `.env`. Wenn Sie auf eines von beiden angewiesen sind, verwenden Sie `npm start` oder `sh Scripts/Install/WithConfig.sh docker compose ...`.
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

OneUptime liefert einfaches HTTP aus, bis Sie einen von drei Wegen wählen, HTTPS hinzuzufügen:

| | OneUptime ein Zertifikat holen lassen | Ein eigenes Zertifikat verwenden | Einen eigenen Reverse Proxy verwenden |
| --- | --- | --- | --- |
| **TLS endet bei** | Dem `ingress` von OneUptime, mit einem kostenlosen Let's-Encrypt-Zertifikat, das er selbst erneuert | Dem `ingress` von OneUptime, mit einem Zertifikat, das Sie ihm geben: von Ihrer eigenen Zertifizierungsstelle, ein Wildcard-Zertifikat oder ein gekauftes | Ihrem Proxy: Caddy, Nginx oder ein Load Balancer |
| **Sie brauchen** | Einen öffentlichen Domainnamen, der auf den Server zeigt, und die Ports 80 und 443, aus dem Internet erreichbar | Ein Zertifikat für Ihre Domain und seinen privaten Schlüssel | Einen Proxy und ein Zertifikat für Ihre Domain |
| **Einstellungen** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Statusseiten auf eigenen Domains** | Funktionieren ohne weitere Einrichtung | Kostenlose Zertifikate mit `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` oder eines, das Sie für jede Domain hochladen | Ihr Proxy muss auch diese Domains ausliefern: siehe [Eigene Domains hinter Ihrem eigenen Proxy](#eigene-domains-hinter-ihrem-eigenen-proxy) |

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

`HOST` muss ein Domainname sein: OneUptime kann kein Zertifikat für eine IP-Adresse oder für `localhost` bekommen. Bleibt `LETS_ENCRYPT_ACCOUNT_KEY` leer, erstellt OneUptime den Kontoschlüssel für Let's Encrypt selbst und bewahrt ihn in seiner Datenbank auf, verschlüsselt mit `ENCRYPTION_SECRET`, sodass ihn auch ein Backup der Datenbank enthält: `npm start` schreibt keinen Schlüssel in `config.env`. `LETS_ENCRYPT_NOTIFICATION_EMAIL` erhält Verlängerungshinweise von Let's Encrypt.

#### Mit den neuen Einstellungen neu starten

```bash
npm start
```

#### Ihre Instanz über HTTPS öffnen

Öffnen Sie `https://oneuptime.example.com`. OneUptime bestellt das Zertifikat beim Start und prüft es danach stündlich; es erneuert es, wenn weniger als 30 Tage übrig sind. Bis das erste Zertifikat eintrifft, meist innerhalb weniger Minuten, liefert der Ingress ein vorläufiges selbstsigniertes aus, und Ihr Browser warnt Sie.
:::

### Zertifikate bei einem anderen ACME-Server oder über DNS bestellen

OneUptime bestellt das Zertifikat von `HOST` und die der eigenen Domains bei Let's Encrypt, das jeden Namen prüft, indem es sich aus dem Internet auf Port 80 mit ihm verbindet. Einstellungen in `config.env` ändern das:

- **Ein anderer ACME-Server.** `ACME_DIRECTORY_URL` bestellt sie bei einer eigenen Zertifizierungsstelle, die ACME spricht, etwa step-ca, HashiCorp Vault oder Active Directory Certificate Services, die ein Server ohne Internetzugang erreichen kann; oder bei einer öffentlichen, die eine External Account Binding verlangt, etwa ZeroSSL oder Sectigo.
- **Der Name von `HOST` über DNS (DNS-01).** `ACME_DNS_PROVIDER` weist den Namen von `HOST` mit dem TXT-Eintrag `_acme-challenge.<HOST>` nach, den OneUptime vor der Prüfung über die API Ihres DNS-Anbieters anlegt und danach entfernt, sodass Port 80 für das Internet geschlossen bleiben kann. Das funktioniert mit Cloudflare und Amazon Route 53. Eigene Domains sind die Namen ihrer Inhaber, in Zonen, in die OneUptime nicht schreiben kann: Sie werden weiterhin auf Port 80 geprüft.

Setzen Sie sie zusätzlich zu den Einstellungen von [OneUptime ein Zertifikat holen lassen](#oneuptime-ein-zertifikat-holen-lassen) und starten Sie mit `npm start` neu. Eine `config.env` von vor diesen Einstellungen hat ihre Zeilen nicht: `npm run update` ergänzt sie.

#### Ihr eigener ACME-Server

Mit step-ca zum Beispiel, in einem Netzwerk, das das Internet nicht erreicht:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime verbindet sich über HTTPS mit dem ACME-Server und muss daher dem Zertifikat des Servers vertrauen: Legen Sie das Stammzertifikat Ihrer Zertifizierungsstelle in die Datei, die `TRUSTED_CA_CERTIFICATES_FILE` nennt (siehe [Ihrer eigenen Zertifizierungsstelle vertrauen](#ihrer-eigenen-zertifizierungsstelle-vertrauen)). Ohne es schlägt die Bestellung fehl und sagt das. Der ACME-Server prüft dann den Namen von `HOST` auf Port 80 des Servers, oder über DNS mit `ACME_DNS_PROVIDER`. Browser vertrauen dem Zertifikat, wenn die Geräte, auf denen sie laufen, Ihrer Zertifizierungsstelle vertrauen, und `npm run doctor` prüft es ebenfalls gegen diese Datei.

Für einen ACME-Server, der eine External Account Binding verlangt, setzen Sie die Schlüssel-ID und den HMAC-Schlüssel, die er Ihnen zeigt, hier die von ZeroSSL:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime verteilt seine Bestellungen nur dann so, dass sie innerhalb der Ratenlimits von Let's Encrypt bleiben, wenn es bei Let's Encrypt bestellt. Ein Zertifikat, das weniger als 90 Tage gilt, wie die von step-ca (24 Stunden, sofern Sie es nicht ändern), wird im selben Anteil seiner Laufzeit erneuert, und von **OneUptime-Zustand** und `npm run doctor` angemahnt, wie eines mit 90 Tagen: Das von `HOST` wird im letzten Drittel erneuert, 8 Stunden bevor ein 24-Stunden-Zertifikat abläuft.

#### Den Namen von HOST über DNS nachweisen

Erstellen Sie bei Cloudflare unter **My Profile > API Tokens** ein API-Token mit den Berechtigungen **Zone > Zone > Read** und **Zone > DNS > Edit** für die Zone, die `HOST` enthält:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Bei Amazon Route 53 geben Sie den Zugriffsschlüssel eines IAM-Benutzers an:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

Lassen Sie auf einer EC2-Instanz den Zugriffsschlüssel leer, um stattdessen die Rolle des Instanzprofils zu verwenden, und setzen Sie das Hop-Limit der Metadaten der Instanz auf 2, damit Container sie erreichen. Der IAM-Benutzer oder die Rolle braucht diese Berechtigungen:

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

OneUptime wartet, bis Route 53 den Eintrag auf all seinen Nameservern ausliefert, bevor der ACME-Server ihn prüft. Schlägt eine Bestellung fehl, sagt **OneUptime-Zustand** im Admin-Dashboard warum, so wie der DNS-Anbieter geantwortet hat: ein Token oder Schlüssel, den er nicht annimmt, eine fehlende Berechtigung oder keine Zone, die `HOST` enthält. Ein Eintrag, den OneUptime nach einer Bestellung nicht entfernen kann, schadet nicht: Das Log nennt ihn, und Sie können ihn von Hand entfernen.

### Ein eigenes Zertifikat verwenden

Der Ingress von OneUptime liefert `HOST` über HTTPS mit einem Zertifikat aus, das Sie bereits haben: einem, das Ihre eigene Zertifizierungsstelle ausgestellt hat, einem Wildcard-Zertifikat oder einem gekauften. Kein Proxy steht davor, und nichts wird bei Let's Encrypt bestellt.

:::steps
#### Das Zertifikat in den Ordner certs legen

Kopieren Sie das Zertifikat, gefolgt von seiner Kette, und seinen privaten Schlüssel in den Ordner `certs` des OneUptime-Ordners, und lassen Sie den Schlüssel nur für seinen Eigentümer lesbar:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Beide Dateien sind im PEM-Format. Die Zertifikatsdatei beginnt mit `-----BEGIN CERTIFICATE-----`: zuerst das Zertifikat Ihrer Domain, dann die Zertifikate der Stellen, die es ausgestellt haben, so wie `fullchain.pem` sie enthält. Die Schlüsseldatei beginnt mit `-----BEGIN PRIVATE KEY-----` oder einer ähnlichen Zeile und hat keine Passphrase, die der Ingress nicht eingeben kann: `openssl pkey -in key.pem -out key-without-passphrase.pem` schreibt sie ohne. Eine `.pfx`- oder `.p12`-Datei liefert beide mit `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` und `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git lässt Ihre Dateien im Ordner `certs` unangetastet.

#### Die Dateien in config.env nennen

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

Das Zertifikat muss `HOST` abdecken: seinen Namen oder ein Wildcard wie `*.example.com`. Beide Pfade beginnen mit `./certs/`: Docker Compose bindet diesen Ordner schreibgeschützt in den Ingress ein, und keinen anderen Ordner dieses Servers. Eine `config.env` von vor diesen Einstellungen hat die Zeilen nicht: `npm run update` ergänzt sie.

#### Mit den neuen Zertifikatseinstellungen neu starten

```bash
npm start
```

`npm start` prüft zuerst die Dateien, wie es der Ingress tut. Es hält an, wenn eine Datei fehlt, wenn der Schlüssel nicht zum Zertifikat gehört, wenn das Zertifikat `HOST` nicht abdeckt, abgelaufen ist oder hinter seiner Kette steht, und wenn `PROVISION_SSL=true` zusätzlich ein weiteres Zertifikat für `HOST` bestellen würde. Es sagt, was zu ändern ist, und mit welchem Zertifikat `HOST` ausgeliefert wird, wenn nichts falsch ist. `npm run doctor` sagt dasselbe.

#### Ihre Instanz öffnen und Ihr Zertifikat ansehen

Öffnen Sie `https://oneuptime.example.com`. Ihr Browser zeigt Ihr Zertifikat.
:::

Um das Zertifikat zu erneuern, kopieren Sie die neuen Dateien unter denselben Namen über die alten. Der Ingress liest sie jede Minute neu und liefert das neue Zertifikat innerhalb von ein oder zwei Minuten aus, ohne Neustart. Er liefert nur ein Paar aus, das seine Prüfungen besteht: ein erneuertes Zertifikat mit dem alten Schlüssel zum Beispiel nicht. Der Ingress behält dann das Zertifikat, das er hat, und sagt in seinem Log warum, `docker compose logs ingress`.

**OneUptime-Zustand** im Admin-Dashboard warnt 14 Tage bevor das Zertifikat abläuft, mit dem `HOST` ausgeliefert wird, und schickt den Server-Administratoren eine E-Mail. Es sagt auch, wann der Ingress stattdessen sein temporäres Zertifikat ausliefert, was geschieht, wenn er Ihres nie ausliefern konnte, und wo Sie nachsehen.

Der [eigenständige Schnellstart](#eigenständiger-schnellstart-ohne-klonen-ohne-nodejs) bindet den Ordner `certs` neben `compose.quickstart.yml` ebenso in seinen Ingress ein: Kopieren Sie die Dateien dorthin, setzen Sie dieselben Zeilen in seine `.env` und führen Sie `docker compose -f compose.quickstart.yml up -d` aus. Fehlt der Ordner, legt Docker ihn beim Start des Schnellstarts an, unter Linux mit root als Eigentümer: Legen Sie ihn vorher selbst mit `mkdir certs` an, um ohne `sudo` Dateien hineinzukopieren. Der Schnellstart hat kein `npm start`, das die Dateien prüft: Liefert sein Ingress sie nicht aus, sagt `docker compose -f compose.quickstart.yml logs ingress`, warum.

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

Die letzte Zeile hält auch den Port für OTLP über gRPC auf der Loopback-Adresse, wo [Ihr Proxy ihn erreicht](#über-ihren-eigenen-proxy).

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

`config.env` behält die Einstellungen der Schritte oben: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` und `TRUSTED_PROXY_HOPS=2`, das Caddy und den Ingress zählt. `npm run doctor -- --all` sagt dann `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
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

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
Die Zertifikatspfade sind die, unter denen Certbot ein Let's-Encrypt-Zertifikat ablegt; verwenden Sie die Pfade Ihres eigenen Zertifikats, wenn es von woanders stammt. Prüfen Sie die Datei und laden Sie Nginx neu mit `sudo nginx -t && sudo systemctl reload nginx`.

Auf Red Hat Enterprise Linux, darauf aufbauenden Systemen wie Rocky Linux und AlmaLinux sowie Fedora lässt SELinux Nginx keine Verbindung zu OneUptime aufbauen, und Besucher erhalten **502 Bad Gateway**, bis Sie `sudo setsebool -P httpd_can_network_connect on` ausführen.

`config.env` behält die Einstellungen der Schritte oben: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` und `TRUSTED_PROXY_HOPS=2`, das Nginx und den Ingress zählt. `npm run doctor -- --all` sagt dann `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Betreiben Sie Traefik auf diesem Server als Dienst oder in einem Container mit `network_mode: host`, damit es `127.0.0.1:8080` erreicht. Seine statische Konfiguration nennt die Einstiegspunkte, einen Zertifikats-Resolver und ein längeres Lese-Timeout, und eine Datei mit dynamischer Konfiguration schickt `HOST` an OneUptime:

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
Traefik holt und erneuert das Zertifikat selbst, reicht den Hostnamen weiter, setzt `X-Forwarded-Proto` und `X-Forwarded-For` anstelle derer, die ein Besucher sendet, und reicht WebSocket-Verbindungen und MCP-Streams durch. Ab Traefik 3 beendet es eine Anfrage, die es nicht innerhalb von 60 Sekunden gelesen hat, etwa einen langen Upload: `readTimeout` gibt ihm die 300 Sekunden des eigenen Ingress von OneUptime. Es begrenzt keinen Anfrage-Body, und der Ingress von OneUptime lehnt einen über 50 MB ab. Starten Sie Traefik nach einer Änderung seiner statischen Konfiguration neu; die dynamische Datei liest es von selbst neu.

Docker-Labels am Ingress von OneUptime können die dynamische Datei ersetzen. Nennen Sie dafür in der statischen Konfiguration Docker statt `file` als Provider, und binden Sie `/var/run/docker.sock` in Traefik ein, wenn es in einem Container läuft:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

Legen Sie `docker-compose.override.yml` neben `docker-compose.yml` an, oder ergänzen Sie Ihre vorhandene Datei; `npm start` und `npm run update` lesen sie:

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

Führen Sie dann `npm start` aus. Die Einstiegspunkte, der Zertifikats-Resolver und das Lese-Timeout bleiben in der statischen Konfiguration, da Labels sie nicht setzen können. `7849` ist der Port, auf dem der Ingress in seinem Container HTTP annimmt.

Steht auch der Proxy von Cloudflare vor Traefik, listen Sie die Adressen von Cloudflare unter `forwardedHeaders.trustedIPs` des Einstiegspunkts auf, damit Traefik die Adresse des Besuchers behält, die Cloudflare sendet, und setzen Sie `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik und der Ingress.

`config.env` behält die Einstellungen der Schritte oben: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` und `TRUSTED_PROXY_HOPS=2`, das Traefik und den Ingress zählt. `npm run doctor -- --all` sagt dann `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy liest das Zertifikat, gefolgt von seiner Kette, und seinen Schlüssel aus einer Datei: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Behalten Sie den Abschnitt `global` von `/etc/haproxy/haproxy.cfg` und setzen Sie diese Abschnitte dahinter, anstelle des Rests:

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
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6` nimmt Besucher über IPv6 und IPv4 an. HAProxy reicht den Hostnamen so weiter, wie der Browser ihn gesendet hat, `option forwardfor` fügt die Adresse des Besuchers zu `X-Forwarded-For` hinzu, und `timeout tunnel` hält WebSocket-Verbindungen offen, solange sie ruhen. Es begrenzt keinen Anfrage-Body, und der Ingress von OneUptime lehnt einen über 50 MB ab. Prüfen Sie die Datei und laden Sie HAProxy neu mit `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` behält die Einstellungen der Schritte oben: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` und `TRUSTED_PROXY_HOPS=2`, das HAProxy und den Ingress zählt. `npm run doctor -- --all` sagt dann `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
Schalten Sie unter Debian und Ubuntu die Module ein, die die Site braucht:

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache fügt die Adresse des Besuchers selbst zu `X-Forwarded-For` hinzu. `upgrade=websocket` braucht Apache 2.4.47 oder neuer. Die Zertifikatspfade sind die, unter denen Certbot ein Let's-Encrypt-Zertifikat ablegt; verwenden Sie die Pfade Ihres eigenen Zertifikats, wenn es von woanders stammt. Schalten Sie die Site ein und laden Sie Apache neu mit `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

Auf Red Hat Enterprise Linux, darauf aufbauenden Systemen wie Rocky Linux und AlmaLinux sowie Fedora lässt SELinux Apache keine Verbindung zu OneUptime aufbauen, und Besucher erhalten **503 Service Unavailable**, bis Sie `sudo setsebool -P httpd_can_network_connect on` ausführen.

`config.env` behält die Einstellungen der Schritte oben: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` und `TRUSTED_PROXY_HOPS=2`, das Apache und den Ingress zählt. `npm run doctor -- --all` sagt dann `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare beendet TLS an seinem Edge, und `cloudflared` auf diesem Server bringt jede Anfrage zum Ingress, sodass kein Port dieses Servers für das Internet offen sein muss. Erstellen Sie den Tunnel mit `cloudflared tunnel create oneuptime`, das seine Credentials-Datei schreibt, und richten Sie `HOST` mit `cloudflared tunnel route dns oneuptime oneuptime.example.com` auf ihn. Verschieben Sie dann die Credentials-Datei nach `/etc/cloudflared` und schicken Sie `HOST` an den Ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Betreiben Sie `cloudflared` auf diesem Server als Dienst oder in einem Container mit `network_mode: host`, damit es `localhost:8080` erreicht, und starten Sie es nach einer Änderung der Datei neu. In einem Tunnel, den Sie stattdessen im Dashboard von Cloudflare verwalten, leiten Sie `HOST` dort an den Dienst `http://localhost:8080`.

Cloudflare reicht den Hostnamen weiter, sendet `X-Forwarded-Proto`, fügt die Adresse des Besuchers zu `X-Forwarded-For` hinzu und reicht WebSocket-Verbindungen durch. Es beendet eine Anfrage mit dem Fehler 524, wenn OneUptime mehr als 100 Sekunden für die Antwort braucht, wo der eigene Ingress von OneUptime 300 Sekunden wartet. Es nimmt in seinen Tarifen Free und Pro Anfrage-Bodys bis 100 MB an, mehr als die 50 MB, die der Ingress von OneUptime annimmt.

Cloudflare reicht nur die Namen weiter, die es ausliefert: Statusseiten, Dashboards und Formulare auf eigenen Domains erreichen den Tunnel nur als Zonen Ihres Cloudflare-Kontos, jede mit einer eigenen Regel oberhalb der letzten an den Tunnel geleitet, oder als Custom Hostnames von Cloudflare for SaaS.

`config.env` behält die Einstellungen der Schritte oben: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` und `TRUSTED_PROXY_HOPS=2`, das Cloudflare und den Ingress zählt, da `cloudflared` keine Adresse zu `X-Forwarded-For` hinzufügt. `npm run doctor -- --all` sagt dann `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
Ein Application Load Balancer beendet TLS mit einem Zertifikat aus dem AWS Certificate Manager und leitet jede Anfrage an Port 80 dieses Servers weiter. Wie bei jedem Proxy auf einer anderen Maschine überspringen Sie den ersten Schritt oben: Der Ingress bleibt auf den Ports 80 und 443, und nur die Sicherheitsgruppe des Load Balancers darf sie erreichen. Richten Sie den Load Balancer ein mit:

- Einer Zielgruppe mit dem Protokoll `HTTP` und dem Port `80`, diesem Server als Ziel und Health Checks auf dem Pfad `/status/live`, den OneUptime unabhängig vom Hostnamen beantwortet.
- Einem Listener für `HTTPS` auf Port 443, mit Ihrem Zertifikat, der an die Zielgruppe weiterleitet, und einem für `HTTP` auf Port 80, der auf HTTPS umleitet.
- Einem Leerlauf-Timeout von 300 Sekunden in den Attributen des Load Balancers, anstelle von 60, so lange, wie der eigene Ingress von OneUptime auf seine langsamsten Antworten wartet.

Der Load Balancer reicht den Hostnamen weiter, sendet `X-Forwarded-Proto`, fügt die Adresse des Besuchers zu `X-Forwarded-For` hinzu und reicht WebSocket-Verbindungen durch. Er begrenzt keinen Anfrage-Body, und der Ingress von OneUptime lehnt einen über 50 MB ab.

`config.env` behält die Einstellungen des Schritts, der OneUptime mitteilt, dass es hinter einem Proxy steht: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` und `TRUSTED_PROXY_HOPS=2`, das den Load Balancer und den Ingress zählt. `npm run doctor -- --all` sagt dann `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Jeder von ihnen sendet `X-Forwarded-Proto`, das OneUptime sagt, dass ein Besucher über HTTPS kam. Jeder andere Proxy muss es ebenfalls senden, sonst werden die Anmelde-Cookies von Statusseiten und Dashboards auf Ihren eigenen Domains auf HTTPS nicht behalten.

#### Ihre Instanz über den Proxy öffnen

Öffnen Sie `https://oneuptime.example.com`. Sie sollten die Anmeldeseite von OneUptime sehen, ausgeliefert mit dem Zertifikat Ihres Proxys.
:::

> [!NOTE]
> OpenTelemetry erreicht OneUptime ebenfalls über Ihren Proxy: über HTTP unter `/otlp` und über gRPC, wie [Über Ihren eigenen Proxy](#über-ihren-eigenen-proxy) beschreibt.

### Sonden, Agenten und die CLI durch eine Firewall lassen

Eine Web Application Firewall vor OneUptime, etwa die von Cloudflare oder AWS WAF, kann Anfragen abweisen, die nicht aus einem Browser kommen. Die Programme von OneUptime nennen sich im Header `User-Agent` jeder Anfrage, sodass Sie eine Regel schreiben können, die sie durchlässt:

| Programm | `User-Agent` |
| --- | --- |
| [Sonden](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| Agenten auf Ihren [Servern](/docs/monitor/server-monitor), [Docker-Hosts](/docs/telemetry/docker-host) und [Kubernetes-Clustern](/docs/telemetry/kubernetes-agent) | `OneUptime-Agent/19.0.0` |
| Der KI-Agent für Kubernetes | `oneuptime-kubernetes-ai-agent/19.0.0` |
| Die anderen [KI-Agenten für die Infrastruktur](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| Die [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| Das [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

Vergleichen Sie jeden Namen bis zu seinem Schrägstrich: Die Version dahinter ändert sich mit jedem Release. Jeder kann diese Namen senden, lassen Sie die Regel also nur die Prüfungen auf Bots und Browser überspringen; den Schlüssel jedes Programms prüft OneUptime selbst. OpenTelemetry Collectors und SDKs senden eigene Namen, und was eine Sonde [für andere Systeme weiterreicht](/docs/probe/incoming-request-ingress), behält den `User-Agent` seines Absenders.

### Eigene Domains hinter Ihrem eigenen Proxy

Statusseiten, Dashboards und Formulare auf eigenen Domains erreichen OneUptime ebenfalls über Ihren Proxy, daher muss der Proxy jede dieser Domains über HTTPS ausliefern. Zwei Einrichtungen tun das, ohne dass der Proxy geändert werden muss, wenn jemand eine Domain hinzufügt, und nur für eine Domain, deren CNAME-Eintrag OneUptime verifiziert hat:

| | Caddy bestellt die Zertifikate | HAProxy reicht die Domains an OneUptime weiter |
| --- | --- | --- |
| **Wer das Zertifikat einer Domain bestellt** | Caddy, wenn jemand die Domain zum ersten Mal öffnet | OneUptime, bei Let's Encrypt, sobald die Domain verifiziert ist |
| **Das Zertifikat von HOST** | Das von Caddy | Das Ihres Proxys |
| **Einstellungen** | Die der Schritte oben | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx tut keines von beiden: Es bestellt keine Zertifikate, und während es TLS für `HOST` beendet, kann es nicht zugleich andere Namen unverändert weiterreichen und trotzdem jeden Besucher gegenüber OneUptime nennen. Hinter Nginx laden Sie für jede Domain unter deren **Weitere Felder** ein Zertifikat hoch, oder Sie stellen stattdessen Caddy oder HAProxy vor OneUptime.

#### Caddy die Zertifikate bestellen lassen

Bevor Caddy ein Zertifikat für einen Namen bestellt, für den es keines hat, fragt es OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` antwortet `200` für die Domain einer Statusseite, eines Dashboards oder eines Formulars, deren CNAME-Eintrag OneUptime verifiziert hat, und `404` für jeden anderen Namen, sodass niemand Caddy Zertifikate für eigene Namen bestellen lassen kann. Ersetzen Sie das Caddyfile der Schritte oben durch:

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

Laden Sie Caddy neu, zum Beispiel mit `sudo systemctl reload caddy`. `config.env` behält die Einstellungen der Schritte oben, `TRUSTED_PROXY_HOPS=2` eingeschlossen: Caddy ersetzt jedes `X-Forwarded-For`, das ein Besucher sendet, durch die Adresse, die es sieht.

Der erste Besuch einer neu verifizierten Domain wartet einige Sekunden, während Caddy ihr Zertifikat bestellt. Eine in der letzten Minute verifizierte Domain kann `404` antworten, bis die Minute vorbei ist, da OneUptime jede Antwort eine Minute lang behält. Caddy reicht jeden Namen so weiter, wie der Browser ihn gesendet hat, sodass OneUptime die Statusseite, das Dashboard oder das Formular dieser Domain ausliefert.

#### Die Domains mit HAProxy an OneUptime weiterreichen

Hier beendet HAProxy TLS für `HOST` mit seinem eigenen Zertifikat und reicht jeden anderen Namen unverändert an den Ingress von OneUptime weiter, der das Zertifikat jeder Domain bei Let's Encrypt bestellt und ausliefert, wie ohne vorgeschalteten Proxy. Eine unverändert weitergereichte Verbindung hat kein `X-Forwarded-For`, dem der Proxy den Besucher hinzufügen könnte, daher nennt HAProxy jeden Besucher stattdessen mit dem PROXY-Protokoll, auf jeder Verbindung, die es zum Ingress öffnet, die von `HOST` eingeschlossen. Der Ingress fügt dann den einzigen `X-Forwarded-For`-Eintrag hinzu, den OneUptime zählt, sodass `TRUSTED_PROXY_HOPS` auf `1` zurückgeht.

Der Ingress sieht die Verbindungen von HAProxy vom Gateway des Docker-Netzwerks von OneUptime kommen. Geben Sie seine Adresse aus:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Tragen Sie sie in `config.env` ein, anstelle von `172.18.0.1`, neben den Einstellungen der Schritte oben:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy liest das Zertifikat von `HOST`, gefolgt von seiner Kette, und seinen Schlüssel aus einer Datei: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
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

Prüfen Sie die Datei und laden Sie HAProxy neu mit `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, und führen Sie dann `npm start` aus. Der Ingress nimmt auf den Ports 8080 und 8443 jetzt nur noch Verbindungen an, die mit dem PROXY-Protokoll beginnen, und `npm start`, `npm run doctor` und die mitgelieferte Sonde erreichen ihn stattdessen auf `127.0.0.1:7848` (siehe [Hinter einem Load Balancer, der das PROXY-Protokoll sendet](#hinter-einem-load-balancer-der-das-proxy-protokoll-sendet)).

`npm run doctor -- --all` sagt dann `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` Eine eigene Domain wird innerhalb von 15 Minuten nach ihrer Verifizierung mit ihrem eigenen Let's-Encrypt-Zertifikat ausgeliefert: Ihre Spalte Status sagt, wann.

## OTLP über gRPC senden

Der Ingress nimmt OTLP über gRPC ohne TLS auf Port 4317 des Servers an, dem Standard von OpenTelemetry, wo `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` es veröffentlicht. Richten Sie einen Exporter mit ausgeschaltetem TLS auf `oneuptime.example.com:4317` und senden Sie Ihren Ingestion-Schlüssel im Header `x-oneuptime-token`. In einem OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Ohne TLS kann jeder im Netzwerk zwischen dem Exporter und OneUptime den Ingestion-Schlüssel und die Telemetrie lesen, verwenden Sie Port 4317 daher in einem Netzwerk, dem Sie vertrauen. Über das Internet senden Sie gRPC über TLS: an Port 443, wenn OneUptime seine Adresse selbst über HTTPS ausliefert, mit einem Let's-Encrypt-Zertifikat (`PROVISION_SSL=true`) oder [Ihrem eigenen](#ein-eigenes-zertifikat-verwenden) (`SSL_CERTIFICATE_FILE`), oder über Ihren eigenen Proxy.

### Über Ihren eigenen Proxy

Ihr Proxy beendet TLS, daher senden Exporter über TLS an `oneuptime.example.com:443`, ohne `insecure: true`. So eingerichtet, wie es [Einen eigenen Reverse Proxy verwenden](#einen-eigenen-reverse-proxy-verwenden) zeigt, reichen Caddy, Traefik, HAProxy und Apache gRPC mit allem anderen weiter. Nginx reicht Trailer standardmäßig nicht weiter, und in ihnen sagt gRPC, ob OneUptime die Telemetrie angenommen hat; deshalb schickt seine Konfiguration gRPC als HTTP/2 ohne TLS an Port 4317.

Jeder andere Proxy muss HTTP/2 von den Exportern annehmen und entweder Trailer weiterreichen oder die Pfade, die mit `/opentelemetry.proto.collector.` beginnen, ebenfalls an Port 4317 schicken. Läuft der Proxy auf einer anderen Maschine, ist das Port 4317 dieses Servers statt `127.0.0.1:4317`: Lassen Sie nur den Proxy ihn erreichen.

### Den Port schließen

Lassen Sie die Einstellung in `config.env` leer und führen Sie `npm start` aus:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP über HTTP funktioniert weiter auf `ONEUPTIME_HTTP_PORT`. Eine `config.env` von vor dieser Einstellung hat keine Zeile dafür, daher bleibt der Port geschlossen, bis `npm run update` die Zeile ergänzt. `NGINX_HTTP2=off` schaltet gRPC auf diesem Port ebenfalls ab.

`npm run doctor` sendet dem Port einen Aufruf ohne Schlüssel, wie ein Exporter, und sagt, ob OneUptime ihn beantwortet.

## Besucheradressen

OneUptime zählt jeden Besucher nach der Adresse, von der er sich verbindet: Die Anmeldelimits, die anderen Limits pro Adresse und die IP-Allowlists von Statusseiten und Dashboards lesen sie alle. Drei Einrichtungen brauchen eine Einstellung, damit diese Adresse die eigene des Besuchers ist:

| Setup | Einstellung |
| --- | --- |
| Personen erreichen OneUptime über IPv6, zum Beispiel über einen `AAAA`-Eintrag | IPv6 im Netzwerk von OneUptime, in `docker-compose.override.yml` |
| Ihr eigener Reverse Proxy steht vor OneUptime | `TRUSTED_PROXY_HOPS=2`, mit dem Ingress veröffentlicht auf `127.0.0.1` (siehe [Einen eigenen Reverse Proxy verwenden](#einen-eigenen-reverse-proxy-verwenden)) |
| Ein Load Balancer, der jede Verbindung selbst beendet, steht davor: der von DigitalOcean, der von Hetzner, ein Linode NodeBalancer, ein AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, mit den Adressen des Load Balancers (siehe [Hinter einem Load Balancer, der das PROXY-Protokoll sendet](#hinter-einem-load-balancer-der-das-proxy-protokoll-sendet)) |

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

### Hinter einem Load Balancer, der das PROXY-Protokoll sendet

Ein Load Balancer, der jede Verbindung selbst beendet, reicht jeden Besucher von seiner eigenen Adresse aus an OneUptime weiter, sodass OneUptime sie alle als einen Besucher zählt. Die meisten solchen Load Balancer können das PROXY-Protokoll senden, das den Besucher am Anfang jeder Verbindung nennt: In den Load-Balancer-Einstellungen von DigitalOcean und Hetzner ist es ein Schalter namens **Proxy Protocol**, und bei einem Linode NodeBalancer das **Proxy Protocol** der Konfiguration jedes Ports.

Schalten Sie es gleichzeitig am Load Balancer und in `config.env` ein. Ist es eingeschaltet, nimmt der Ingress dort, wo `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` und `ONEUPTIME_OTLP_GRPC_PORT` ihn veröffentlichen, nur Verbindungen an, die mit dem PROXY-Protokoll beginnen, und verwirft alle anderen:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` sind die Adressen, von denen aus sich der Load Balancer mit diesem Server verbindet, durch Kommas getrennt: der Bereich seines privaten Netzwerks oder seine eigenen Adressen. OneUptime übernimmt die Adresse des Besuchers aus dem PROXY-Protokoll nur bei Verbindungen von ihnen, und eine Verbindung von anderswo behält ihre eigene. Führen Sie dann `npm start` aus, das anhält, wenn der Schalter ohne Adresse eingeschaltet ist.

Lassen Sie nichts außer dem Load Balancer diese Ports erreichen, mit der Firewall Ihres Cloud-Anbieters: Wer sie von einer Adresse erreicht, der Sie vertrauen, kann jede Adresse als seine eigene ausgeben.

Die eigenen Anfragen dieses Servers, von den mitgelieferten Sonden, der Prüfung, mit der `npm start` endet, und `npm run doctor`, gehen an `127.0.0.1:7848`, wo der Ingress sie ohne das PROXY-Protokoll annimmt, solange es eingeschaltet ist; `npm start` richtet die Sonden dorthin und sagt das. Lassen Sie `TRUSTED_PROXY_HOPS`, wie es ist: Ein Load Balancer, der das PROXY-Protokoll sendet, fügt kein `X-Forwarded-For` hinzu.

Der [eigenständige Schnellstart](#eigenständiger-schnellstart-ohne-klonen-ohne-nodejs) nimmt beide Einstellungen in seiner `.env` an. Seine Sonde erreicht den Ingress über dessen Namen im eigenen Netzwerk des Schnellstarts, richten Sie sie daher auch dort auf den Port, der Anfragen ohne das PROXY-Protokoll annimmt, mit `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in derselben `.env`: Sonst zeigt sie Getrennt und führt keinen Monitor aus.

Um es auszuschalten, leeren Sie `INGRESS_PROXY_PROTOCOL` in `config.env`, schalten es am Load Balancer aus und führen `npm start` aus.

Wenn sich mehrere Personen von einer privaten Netzwerkadresse aus anmelden, sagt das die Seite **OneUptime-Zustand** im Admin Dashboard, mit der Einstellung, die das ändert.

## Hinter einem ausgehenden Proxy

Erreicht dieser Server das Internet nur über einen Proxy, brauchen ihn drei Teile von OneUptime. Jeder nimmt ihn von einer eigenen Stelle:

| Was das Internet erreicht | Wo sein Proxy festgelegt wird |
| --- | --- |
| Die App und der globale Runner von OneUptime sowie der Worker, der kritische Worker und der Telemetry Writer des Scale-Overlays: E-Mail- und SMS-Anbieter, Slack, Microsoft Teams, Webhooks, LLM-Anbieter und Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` und `NO_PROXY` in `config.env` |
| Die Sonde, für die Websites, die sie überwacht | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` und `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, wenn es die Images von OneUptime herunterlädt | Der eigene Proxy des Docker-Daemons |

Bevor es etwas herunterlädt, warnt `npm start`, wenn ein Proxy gesetzt ist, der Docker-Daemon aber keinen hat, und wenn Ihre Shell einen Proxy hat, den `config.env` nicht nennt.

:::steps
### Den Proxy in config.env setzen

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

Ein Benutzername und ein Passwort gehören prozentkodiert in die URL: `http://user:p%40ss@proxy.corp.example:3128` für das Passwort `p@ss`. Nennen Sie den Proxy mit einer Adresse, die die Container erreichen. In einem Container sind `127.0.0.1` und `localhost` der Container selbst, nicht dieser Server.

Die eigenen Dienste von OneUptime werden immer direkt erreicht. `NO_PROXY` nennt die anderen Hosts, die direkt erreicht werden, durch Kommas getrennt: einen Namen, eine Endung wie `.corp.example` oder einen Bereich wie `10.0.0.0/8`. Eine `config.env` von vor diesen Zeilen hat sie nicht: `npm run update` ergänzt sie.

### Dem Docker-Daemon den Proxy geben

Öffnen Sie unter Linux ein Drop-in für den Dienst von Docker:

```bash
sudo systemctl edit docker
```

Fügen Sie diese Zeilen hinzu und speichern Sie:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Starten Sie Docker neu. Die Container von OneUptime halten an, während es neu startet:

```bash
sudo systemctl restart docker
```

`docker info` zeigt den Proxy jetzt als `HTTP Proxy` und `HTTPS Proxy`. Unter Docker Desktop legen Sie ihn stattdessen in den eigenen Einstellungen von Docker Desktop fest, unter Resources, dann Proxies.

### OneUptime mit dem Proxy starten

```bash
npm start
```

Die Container werden mit dem Proxy neu erstellt. `docker compose restart` liest `config.env` nicht neu ein.
:::

Um zu sehen, was der Server verwendet, öffnen Sie das Support-Paket im Admin-Dashboard. Sein `outboundProxy` nennt den Proxy mit Host und Port, nie seinen Benutzernamen oder sein Passwort, und listet die Hosts auf, die direkt erreicht werden, was `NO_PROXY` auch sagt. Siehe [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access#hinter-einem-ausgehenden-proxy) dazu, welche Verbindungen den Proxy nutzen.

## Ihrer eigenen Zertifizierungsstelle vertrauen

OneUptime vertraut den öffentlichen Zertifizierungsstellen. Ein Server, dessen Zertifikat Ihre eigene Zertifizierungsstelle signiert hat, wird abgelehnt, bis OneUptime auch dieser Stelle vertraut: ein SMTP-Relay, ein SSO-Anbieter, ein Webhook, eine Website, die Sie überwachen, oder ein Proxy, der TLS untersucht. Eine Einstellung lässt jeden Teil von OneUptime ihr vertrauen.

:::steps
### Die Zertifikate auf den Server legen

Kopieren Sie das Zertifikat Ihrer Zertifizierungsstelle in den Ordner `certs` des OneUptime-Ordners und lassen Sie jeden Benutzer des Servers es lesen:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

Die Datei ist im PEM-Format: Sie beginnt mit `-----BEGIN CERTIFICATE-----`. Um mehreren Stellen zu vertrauen, legen Sie ihre Zertifikate nacheinander in die Datei. Ein Zertifikat im DER-Format wandeln Sie mit `openssl x509 -inform der -in ca.crt -out ca.pem` um. Git lässt Ihre Dateien im Ordner `certs` unangetastet.

### Die Datei in config.env nennen

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

Ein Pfad, der nicht mit `/` beginnt, wird ab dem OneUptime-Ordner gelesen. Eine `config.env` von vor dieser Einstellung hat die Zeile nicht: `npm run update` ergänzt sie.

### OneUptime mit Ihrer Zertifizierungsstelle starten

```bash
npm start
```

`npm start` prüft zuerst die Datei. Es hält an, wenn die Datei fehlt oder kein Zertifikat enthält, und sagt, wie vielen Zertifizierungsstellen OneUptime vertraut.
:::

Docker Compose bindet die Datei schreibgeschützt in die App, den Ingress, die Sonden und den globalen Runner ein, und in den Worker, den kritischen Worker und den Telemetry Writer des Scale-Overlays. Jeder davon vertraut ihr zusätzlich zu den öffentlichen Zertifizierungsstellen: für E-Mail, Single Sign-on, Webhooks, LLM-Anbieter, Let's Encrypt oder [Ihren eigenen ACME-Server](#zertifikate-bei-einem-anderen-acme-server-oder-über-dns-bestellen) und jeden Monitor. Beim Start geben die Sonden sie außerdem an die Browser synthetischer Monitore weiter. Der [eigenständige Schnellstart](#eigenständiger-schnellstart-ohne-klonen-ohne-nodejs) bindet sie ebenso in seine App, seinen Ingress, seine Sonde, seinen globalen Runner und seinen Doctor ein: Nennen Sie sie in seiner `.env`, vom Ordner aus, in dem `compose.quickstart.yml` liegt, etwa `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`, und führen Sie dann `docker compose -f compose.quickstart.yml up -d` aus. Er hat kein `npm start`, das die Datei prüft: Fehlt die Datei, hält der Start an, bevor er einen Container ersetzt.

Jeder Container liest die Datei beim Start. Nachdem Sie den Inhalt der Datei geändert haben, starten Sie OneUptime neu:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` und `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` erreichen keinen Container und ändern daher nichts: `npm run doctor` sagt das, wenn es sie findet. Schalten Sie Zertifikatsprüfungen nicht ab, um einen solchen Server zu erreichen. Jeder im Netzwerk könnte dann lesen und ändern, was OneUptime sendet.

`TWILIO_CA_BUNDLE` nennt, wenn gesetzt, die einzigen Zertifizierungsstellen, denen die Anfragen von OneUptime an Twilio vertrauen: nicht die öffentlichen und nicht Ihre. Lassen Sie es leer, und diese Anfragen vertrauen beiden.

**OneUptime-Zustand** im Admin-Dashboard warnt 30 Tage bevor eine Ihrer Zertifizierungsstellen abläuft, und sagt, wann eine abgelaufen ist oder die Datei nicht gelesen werden kann. Das Support-Paket listet sie in `trustedCaCertificates` auf: Name, Aussteller, Ablaufdatum und Fingerabdruck jeder einzelnen, nie die Datei selbst.

## Checkliste für den Produktivbetrieb

Docker Compose betreibt jeden Dienst einmal auf einem einzigen Server, was zu kleinen Teams und Homelabs passt. Bevor Sie sich darauf verlassen, gehen Sie diese Liste durch.

| Bereich | Was zu tun ist |
| --- | --- |
| **Geheimnisse** | Kein Wert in `config.env` ist noch ein Platzhalter `please-change-this-to-random-value`. Siehe [Zufällige Geheimnisse erzeugen](#zufällige-geheimnisse-erzeugen), und [Das Datenbankpasswort ändern](#das-datenbankpasswort-ändern) für eine Installation, die mit dem Platzhalter in `DATABASE_PASSWORD` gestartet ist. Nur Sie können `config.env` lesen: `npm run doctor` meldet, wenn andere Benutzer des Servers es können, und `npm run doctor -- --fix` ändert das. Siehe [Geheimnisse in Ihrem Geheimnisspeicher aufbewahren](/docs/self-hosted/hardening#geheimnisse-in-ihrem-geheimnisspeicher-aufbewahren). |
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

### Prüfen, ob sich ein Backup wiederherstellen lässt

Ein geschriebenes Backup ist noch kein Backup, das sich wiederherstellen lässt. Um eines zu prüfen, führen Sie aus:

```bash
npm run backup -- --verify
```

Nach dem Backup stellt es den Dump mit `pg_restore --exit-on-error` in ein temporäres PostgreSQL in Docker wieder her, zählt seine Projekte und entfernt das temporäre PostgreSQL. Nichts, was OneUptime nutzt, ändert sich. Lässt sich der Dump nicht wiederherstellen, sagt der Lauf warum und endet mit einem Fehler, und der Dump wird behalten. Setzen Sie `BACKUP_VERIFY=weekly` in `config.env`, und das nächtliche Backup prüft seinen Dump einmal pro Woche, und jede Nacht nach einer Prüfung, die nicht bestanden hat.

Die Prüfung braucht freien Speicherplatz dort, wo Docker seine Daten ablegt, für eine zweite Kopie der Datenbank. Reicht er nicht, oder kann Docker das temporäre PostgreSQL nicht starten, läuft die Prüfung nicht: Der Lauf sagt warum und endet mit einem Fehler, und das Backup wird behalten. Jede Prüfung teilt OneUptime mit, wie sie verlief, sodass die Server-Einrichtung zeigt, wann sich ein Backup zuletzt wiederherstellen ließ und wie lange die Wiederherstellung dauerte. Mit `BACKUP_VERIFY=weekly` und keiner bestandenen Prüfung in 30 Tagen sagt die Server-Einrichtung, dass nicht nachgewiesen ist, dass sich die Backups wiederherstellen lassen.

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

Der Schlüssel oder das SSH-Konto muss dort Dateien schreiben, lesen, auflisten und löschen dürfen. `npm run doctor` tut jedes davon mit einer Testdatei und meldet, was fehlgeschlagen ist, sodass ein Fehler vor dem nächtlichen Backup auffällt. Die Schlüssel und die Passphrase werden nie angezeigt oder in `Backups/backup.log` geschrieben. Der ClickHouse-Export, den `--with-clickhouse` schreibt (unten beschrieben), wird mit seinem Dump kopiert: Jede seiner Dateien wird darauf geprüft, dass sie dort so groß ist wie hier, und er wird dort mit dem Dump gelöscht. Ein natives ClickHouse-Backup nach `File(...)` wird nicht kopiert: Es bleibt im Volume `oneuptime_clickhouse`, auf diesem Server. Damit es ebenfalls vom Server weg ist, schreiben Sie es nach `S3(...)`, oder verwenden Sie `--with-clickhouse`.

Schlägt eine Kopie fehl, bleibt das Backup im Ordner `Backups`, der Lauf nennt den Grund und endet mit einem Fehler, und Server-Einrichtung zeigt das Backup als fehlgeschlagen an, mit dem Hinweis, dass das letzte Backup nicht vom Server kopiert wurde. Andernfalls zeigt Server-Einrichtung, ob das letzte Backup vom Server kopiert wurde oder nur auf diesem Server liegt. Ein ClickHouse-Export, der nicht vollständig kopiert wurde, ist ebenfalls eine fehlgeschlagene Kopie, und was davon kopiert wurde, wird dort gelöscht. Ist der ClickHouse-Teil ein natives Backup nach `File(...)`, zeigt Server-Einrichtung, dass das Backup vom Server weg kopiert wurde, außer seinem ClickHouse-Teil.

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

Um PostgreSQL wiederherzustellen, lassen Sie PostgreSQL laufen und setzen `DATABASE_RESTORE_*` in `config.env` (bleibt `DATABASE_RESTORE_PASSWORD` leer, wird `DATABASE_PASSWORD` wiederverwendet). Führen Sie dann `npm run restore` (oder `bash restore.sh`) aus: Es stellt das neueste Backup im Ordner `Backups` wieder her und zeigt, bevor es nachfragt, wann dieses Backup erstellt wurde, wie alt es ist, seine Größe und die Version, die es erstellt hat, und listet die fünf neuesten auf. Um ein anderes wiederherzustellen, nennen Sie es: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, oder setzen Sie `DATABASE_RESTORE_FILENAME` auf seinen Namen. Backups, die ein älteres Release `db-<day of the month>.backup` genannt hat, werden genauso wiederhergestellt. Bevor es nachfragt, prüft es auch, ob `ENCRYPTION_SECRET` der Schlüssel ist, mit dem das Backup verschlüsselt wurde, und hält an, wenn nicht: Setzen Sie `ENCRYPTION_SECRET` auf den Wert, den es auf der Installation hatte, die das Backup erstellt hat, und führen Sie es dann erneut aus. Ein Backup, das erstellt wurde, während `ENCRYPTION_SECRET` rotiert wurde, braucht beide Schlüssel dieser Rotation, so wie die Installation, die es erstellt hat, sie hatte: den neuen als `ENCRYPTION_SECRET` und den, den er ersetzt hat, als `ENCRYPTION_SECRET_PREVIOUS`.

Die Wiederherstellung stoppt OneUptime selbst und startet es am Ende wieder, lassen Sie es also laufen. Bevor sie etwas ändert, sichert sie die Datenbank in ihrem jetzigen Zustand in `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` überspringt das). Sie stellt das Backup in eine neue Datenbank wieder her, bringt diese auf die installierte Version von OneUptime und setzt sie erst dann an die Stelle der Datenbank von OneUptime, die sie als `oneuptimedb_old_<time>` behält. Schlägt ein Schritt fehl, nennt sie ihn, und die Datenbank von OneUptime bleibt, wie sie war. Sobald Sie mit den wiederhergestellten Daten zufrieden sind, löschen Sie die alte Datenbank mit dem Befehl, den die Wiederherstellung am Ende ausgibt.

Ein Backup lässt sich auf der Version von OneUptime wiederherstellen, die es erstellt hat, oder auf einer neueren. Um mit einem Backup, das eine ältere Version erstellt hat, auf diese Version zurückzugehen, führen Sie `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback` aus: Es checkt diese Version aus und setzt das Backup an die Stelle der Datenbank, bevor es sie startet, wie [Zurückgehen mit Docker Compose](/docs/installation/upgrading#zurückgehen-mit-docker-compose) beschreibt. `npm run rollback` geht bis 14.0.94 zurück: Für eine ältere Version checken Sie ihr Tag aus und setzen `APP_TAG` darauf, wie dieser Abschnitt sagt, und stellen dann ein Backup wieder her, das diese Version erstellt hat. Mit einem eigenen PostgreSQL (`DATABASE_RESTORE_HOST`) braucht dessen Benutzer das Recht, Datenbanken anzulegen (`ALTER USER <user> CREATEDB;`), und muss Eigentümer der Datenbank von OneUptime oder Superuser sein.

> [!CAUTION]
> `restore.sh` ersetzt die ganze Datenbank durch das Backup: Was sich seit der Erstellung des Backups geändert hat, ist aus OneUptime verschwunden. Es fragt nach, bevor es beginnt; prüfen Sie das Backup und den Datenbanknamen, die es anzeigt.

## Nur betreiben, was Sie brauchen

Viele Server betreiben OneUptime für eine einzige Aufgabe, etwa um Websites zu überwachen und eine Statusseite zu veröffentlichen. Ein Master-Administrator kann die Produkte, die niemand nutzt, für alle Projekte des Servers auf einmal ausschalten, im Admin Dashboard unter **Einstellungen > Produkte**.

- **Voreinstellungen** setzen alle Schalter mit einem Klick: **Monitoring und Status-Seiten** behält Monitore, Vorfälle, Bereitschaft, Statusseiten und Geplante Wartung; **Reaktion auf Vorfälle** fügt Warnungen, SLOs, Arbeitsabläufe und Runbooks hinzu; **Alles** behält alle Produkte. **Produkte einzeln auswählen** schaltet ein einzelnes Produkt um. Benutzer, Teams und Projekteinstellungen sind immer eingeschaltet.
- Ein ausgeschaltetes Produkt verschwindet aus dem Menü **Produkte** jedes Projekts, von der Startseite und aus der Suche, und **Projekteinstellungen > Produkte** zeigt es als ausgeschaltet an. Ein Link auf eine seiner Seiten sagt, dass das Produkt auf diesem Server ausgeschaltet ist und wer es einschalten kann.
- Die API, Arbeitsabläufe und die Apps für Slack, Microsoft Teams, Mattermost und Matrix lehnen es ab, Datensätze des Produkts anzulegen, zu ändern oder zu löschen, und KI fragen lässt es aus. Lesen funktioniert weiterhin, weil Produkte, die eingeschaltet bleiben, Datensätze anderer zeigen: Ein Vorfall nennt seine Monitore.
- OneUptime AI beginnt keine Arbeit am Produkt: keine Untersuchung, keinen Postmortem-Entwurf, keine Behebung, keine Code-Korrektur und keinen Einblick. Solange Runbooks ausgeschaltet ist, wird ein Runbook weiterhin von seinem eigenen Zeitplan, seinem Webhook und seinen Regeln gestartet, und nichts anderes startet eines: weder eine Person noch die automatische Behebung, OneUptime AI, ein Sicherheits-Playbook oder ein Workflow.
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

Sechs Dienste laufen weiterhin: `ingress`, `app`, `probe-1`, `browser-runner`, `postgres` und `clickhouse`. ClickHouse bleibt, weil Monitore ihre Ergebnisse und Logs darin speichern. Auf Kubernetes setzen Sie `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` und `globalRunner.enabled: false` in Ihren Helm-Values.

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

Auf einem Server, auf dem Docker weniger als 16 GB Arbeitsspeicher hat, gibt `npm start` ClickHouse, Valkey und `probe-1` je ein eigenes Speicherlimit und schreibt es in `config.env`. Die eigenen Dienste von OneUptime führen kein Node.js mehr aus und haben kein Limit, das sich setzen ließe: `npm start` hält stattdessen für jeden einen Anteil des Speichers frei, so viel, wie sein Node.js-Heap hatte. Eine Lastspitze lässt dann einen Dienst innerhalb seines eigenen Limits arbeiten, statt dem ganzen Server den Speicher zu nehmen. Mit den Shared Buffers von PostgreSQL und den freigehaltenen Anteilen kommen die Limits zusammen auf etwa vier Fünftel des Speichers, und `npm start` gibt aus, was es gesetzt hat.

| Einstellung | Was sie begrenzt | Anteil am Speicher | Mindestens |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in Bytes | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` und `browser-runner`, jeden für sich: die Sonde und die Browser ihrer synthetischen Läufe | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` beträgt auf jedem Server, auf dem es gesetzt wird, 2048 MB: Platz in `browser-runner` für einen synthetischen Lauf von bis zu 1,5 GiB, sodass `probe-1` seine synthetischen Läufe einen nach dem anderen ausführt, was das Log von `browser-runner` beim Start meldet. Es zählt nicht zu den vier Fünfteln, denn der Browser eines Laufs, meist 600 bis 900 MiB, belegt seinen Speicher nur, solange der Lauf dauert. Solange `config.env` `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` oder `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES` setzt, gibt `npm start` `probe-1` kein Limit und meldet das bei jedem Start: Eine `config.env` aus Release 18.3.0 oder früher setzt sie auf `4` und `1610612736`, also vier Läufe gleichzeitig mit je bis zu 1,5 GiB, die 2048 MB nicht fassen. Leeren Sie beide, damit das Limit gesetzt wird.

`npm start` füllt eine Einstellung, die leer ist oder fehlt, und behält einen Wert, den Sie gesetzt haben: Eine Einstellung, die Sie leeren, wird beim nächsten Start neu bemessen. Mit 16 GB oder mehr setzt es keine, und jeder Dienst behält seinen eigenen Standardwert. Mit dem Low-RAM-Overlay setzt es ebenfalls keine, da dieses jeden Container selbst begrenzt. Eine Installation von vor diesen Einstellungen hat `VALKEY_MAX_MEMORY=2gb` in `config.env`, das `npm start` behält: Wenn es sagt, dass die Limits zu viel des Arbeitsspeichers ausmachen, leeren Sie diese Einstellung.

`npm start` schreibt außerdem den Speicher, für den es die Limits bemessen hat, als `ONEUPTIME_MEMORY_SIZED_FOR` in `config.env`. Ändert sich der Speicher von Docker um mehr als 5 %, etwa wenn Sie die Größe des Servers ändern, bemisst es jedes Limit neu, das noch den Wert hat, den es geschrieben hat. Mit 16 GB oder mehr und ohne das Scale-Overlay leert es sie, sodass jeder Dienst wieder seinen eigenen Standard nimmt. Es gibt jedes Limit aus, das es geändert hat. Ein Limit, das Sie geändert haben, bleibt so, wie Sie es gesetzt haben; beträgt es weniger als die Hälfte dessen, was `npm start` ihm geben würde, meldet `npm start` das bei jedem Start.

ClickHouse lehnt eine Abfrage ab, die es über sein Limit brächte, und ein volles Valkey lehnt Schreibvorgänge ab, die die Absender der Telemetrie wiederholen. Eine `config.env` aus der Zeit vor 19.0.0 kann noch die Node.js-Heaps enthalten, die `npm start` geschrieben hat, etwa `APP_NODE_MAX_HEAP_MB`: `npm start` leert jeden, der noch den Wert hat, den es geschrieben hat, da nichts sie mehr liest, und der Server nennt einen, den Sie selbst gesetzt haben.

Mit dem Scale-Overlay bemisst `npm start` die Limits auf jedem Server, auch mit 16 GB oder mehr, und hält für jedes Replikat der Dienste `worker`, `critical-worker` und `telemetry-writer` des Overlays einen Anteil frei. Sein Valkey nimmt `SCALE_VALKEY_MAX_MEMORY`, 4 GB, wenn leer, statt `VALKEY_MAX_MEMORY`, und PostgreSQL 1 GB Shared Buffers. Das Overlay startet dieses Valkey nur, wenn `COMPOSE_PROFILES` ein Profil nennt, egal welches: Mit dem Overlay allein rechnet `npm start` keines ein und überlässt die 4 GB ClickHouse. Die Anteile der Dienste sind daher kleiner, und ClickHouse nimmt, was von 85 % des Speichers übrig bleibt. Für keinen Dienst werden mehr als 8096 MB freigehalten.

| Einstellung | Was sie begrenzt | Anteil am Speicher | Mindestens |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in Bytes | Der Rest von 85 % | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` und `browser-runner`, jeden für sich: die Sonde und die Browser ihrer synthetischen Läufe | 1/8 | 2048 MB |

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
| `worker` | Worker, die die Hintergrundjobs anstelle von `app` ausführen (`WORKER_REPLICAS`, Standard `2`). | Setzen Sie `DISABLE_QUEUE_WORKERS=true`, damit `app` nur API/UI/Ingest bedient. |
| `critical-worker` | Worker, die allein die Benachrichtigungen der Bereitschaft und Eskalationen, die Ergebnisse der Sonden, die Auswertungen der Telemetrie-Monitore und die Folgeschritte neuer Vorfälle übernehmen, sodass eine Flut von Telemetrie sie nicht bremsen kann (`CRITICAL_WORKER_REPLICAS`, Standard `2`). | Setzen Sie `WORKER_QUEUES=-critical`, damit `app` und `worker` diese Warteschlangen ihnen überlassen. |
| `telemetry-writer` | ClickHouse-Fan-in-Schreibschicht fester Größe (`TELEMETRY_WRITER_REPLICAS`, Standard `2`). | Setzen Sie `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | PgBouncer-Transaktions-Verbindungspooler auf dem internen Port `6432`. | Setzen Sie `DATABASE_HOST=pgbouncer` und `DATABASE_PORT=6432`. |

`npm start` hält an, bevor es irgendetwas startet, solange `config.env` Arbeit an eine Schicht übergibt, die nicht laufen würde, und sagt, was hinzuzufügen ist: `DISABLE_QUEUE_WORKERS=true` ohne `worker`-Dienst würde die Warteschlangen niemandem überlassen, sodass keine Benachrichtigung gesendet und kein geplanter Job ausgeführt würde, und `WORKER_QUEUES=-critical` ohne `critical-worker`-Dienst würde die Benachrichtigungen der Bereitschaft niemandem überlassen. Läuft eine Schicht auf einem anderen Server, etwa Worker, die ihre Jobs aus dem PostgreSQL dieses Servers holen, nennen Sie sie in `config.env`, wie in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

Die `worker`-Container starten nur die Queue-Worker (`APP_ROLE=worker`) und die `telemetry-writer`-Container nur die Telemetrie-Endpunkte (`APP_ROLE=telemetry-writer`): Keiner von beiden bedient die API, die UI oder die Dokumentation oder lauscht auf OTLP über gRPC oder auf MQTT. Damit einer davon auch API, UI und Dokumentation startet, setzen Sie `WORKER_APP_ROLE=all` oder `TELEMETRY_WRITER_APP_ROLE=all` in `config.env`. Die `critical-worker`-Container starten allein die Worker der kritischen Warteschlangen (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), was auch immer `WORKER_QUEUES` in `config.env` den anderen gibt.

Mit dem Overlay bemisst `npm start` die Speicherlimits passend zum Server und hält für jeden `worker`, `critical-worker` und `telemetry-writer` einen Anteil des Speichers frei, wie der Abschnitt zu den Speicherlimits oben beschreibt.

Sie können die Limits der Datenspeicher auch direkt in `config.env` feinabstimmen, über `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE` und den Speicher von Valkey: Unter diesem Overlay ist das `SCALE_VALKEY_MAX_MEMORY` (`4gb`, wenn leer), nicht `VALKEY_MAX_MEMORY`.

Mit dem Profil `pgbouncer` sieht PostgreSQL nur die Verbindungen, die der Pool von PgBouncer öffnet: höchstens `PGBOUNCER_DEFAULT_POOL_SIZE` (standardmäßig 200), begrenzt durch `PGBOUNCER_MAX_DB_CONNECTIONS`. Sind sie alle belegt, warten Anweisungen in PgBouncer und werden nach `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 Sekunden) abgelehnt. **Zustand > Kapazität** liest den Pool von PgBouncer: Sobald eine Anweisung darin eine Sekunde gewartet hat, oder Anweisungen bei zwei Ablesungen im Abstand von einer Sekunde warten, ist **PostgreSQL-Verbindungen** nahe am Grenzwert, und die Master-Admins erhalten eine E-Mail. Ein voller Pool, in dem nichts wartet, ist fehlerfrei. Erhöhen Sie `PGBOUNCER_DEFAULT_POOL_SIZE` in `config.env`, innerhalb von `PGBOUNCER_MAX_DB_CONNECTIONS` (standardmäßig 450) und `POSTGRES_MAX_CONNECTIONS` (standardmäßig 500), und erhöhen Sie diese ebenfalls, wenn er mehr braucht, und führen Sie `npm start` aus. Oder geben Sie PostgreSQL mehr CPU, damit jede Anweisung ihre Verbindung kürzer hält. Neben den Verbindungen des Pools hat PostgreSQL eine je Server, der Hintergrundjobs ausführt: Über sie erfährt er von neuen Jobs.

Damit das Overlay und seine Profile über `npm start` und `npm run update` hinweg aktiv bleiben, setzen Sie sie in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` und `COMPOSE_PROFILES` mit den Profilen, die Sie betreiben, etwa `worker,pgbouncer`. `config.example.env` listet jede Einstellung auf, die das Overlay liest.

Um zu erfahren, ob ein Server das Overlay braucht, öffnen Sie **Admin Dashboard → OneUptime-Zustand → Kapazität**. Der **Kapazitätsplan** sagt, ob auf dem Server etwas knapp ist: Eine Grenze ist fast erreicht, oder Telemetrie wird abgelehnt. Sobald das so ist, gibt er die `config.env`-Zeilen aus, die die Stufen des Profils `medium` betreiben, zusammengeführt mit den Dateien und Profilen, die `config.env` bereits nennt, dann `npm start`.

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

## Alltägliche Aufgaben ausführen

`./oneuptime` im Ordner, in dem OneUptime installiert ist, führt die alltäglichen Aufgaben einer Docker-Compose-Installation aus. Jeder Befehl wirkt nur auf das Compose-Projekt dieser Installation: Kein Befehl stoppt oder entfernt die Container, Images oder Volumes von etwas anderem auf dem Server.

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

`logs`, `ps`, `stop` und `restart` brauchen nur Docker und funktionieren daher auf einem Server ohne Node.js oder npm. Die anderen Befehle führen dieselben Skripte aus wie `npm start`, `npm run update` und die übrigen, mit Node.js und ohne npm, außer `upgrade`, das npm braucht, wie `npm run upgrade`. Die npm-Skripte funktionieren weiterhin. Geben Sie `npm run logs` den Dienst nach `--` an, wie in `npm run logs -- app`: npm warnt, dass `--services=app` nicht mehr funktionieren wird. Wenn `./oneuptime doctor` den Doctor ausführt, nennen seine Behebungen `./oneuptime`-Befehle.

### Die Adresse, HTTPS oder die Produkte ändern

Der Installer fragt nach der Adresse, unter der Personen OneUptime öffnen, wie sie sich über HTTPS verbinden und welche Produkte es betreibt, aber nur auf einem neuen Server. `./oneuptime configure` stellt dieselben Fragen bei einer Installation, die Sie bereits haben. Jede Frage zeigt den aktuellen Wert aus `config.env`, den Sie mit der Eingabetaste behalten. Es ändert nur die Einstellungen, die Sie geändert haben, und startet OneUptime dann mit ihnen. Docker Compose erstellt nur die Container neu, deren Einstellungen sich geändert haben.

```bash
./oneuptime configure
```

Um die Antworten zu geben, ohne gefragt zu werden, etwa in einem Skript:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` nimmt `http`, `letsencrypt` oder `proxy` (Ihr eigener Reverse Proxy) an. `--products` nimmt `everything`, `monitoring-and-status-pages` oder `incident-response` an. Fügen Sie `--no-restart` hinzu, um `config.env` zu ändern, ohne OneUptime zu starten.

Um eine einzelne Einstellung zu lesen oder zu ändern und OneUptime dann damit zu starten:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` sagt, welche Dienste die Einstellung lesen, die `./oneuptime start` damit neu erstellt. Es lehnt einen Namen ab, den kein Teil von OneUptime liest, und nennt die Einstellung, die Sie vermutlich meinten.

### OneUptime beim Hochfahren des Servers starten

```bash
./oneuptime enable-boot
```

Damit startet systemd Docker, wenn der Server hochfährt. Docker startet dann die Container von OneUptime wieder.

## OneUptime aktualisieren

Sichern Sie zuerst, dann führen Sie aus:

```bash
git checkout release
npm run update
```

`npm run update` übernimmt neue Einstellungen aus `config.example.env` in Ihre `config.env` (Ihre eigenen Werte bleiben), lädt die neuen Images und startet das neue Release. Wie `npm start` endet es mit **OneUptime is up!**

Die neuen Einstellungen kommen ans Ende von `config.env`, unter eine Zeile, die das Release nennt, jede mit dem Kommentar aus `config.example.env`, der sie erklärt, und `npm run update` gibt ihre Namen aus. Eine Einstellung, die kein Release mehr liest, bleibt, wo sie ist: `npm run update` nennt sie, sodass Sie ihre Zeile löschen können.

Das laufende Release bedient weiter, während das neue startet. Zuerst laufen die Datenbankmigrationen des neuen Releases in einem eigenen Container. Die meisten dauern Sekunden. Eine, die einen Index auf einer großen Tabelle aufbaut oder auf eine Sperre wartet, kann viele Minuten dauern. Lassen Sie sie fertig laufen: Halten Sie sie an, wird die Migration rückgängig gemacht, und das nächste `npm start` führt sie erneut aus. Dann startet die neue App neben der alten und übernimmt, sobald sie bereit ist. Dazwischen antwortet OneUptime etwa zwei Sekunden lang nicht, während Docker `ingress` ersetzt. Wird die neue App nicht bereit, bedient die alte weiter, und `npm run update` hält an und sagt, warum, mit den letzten Zeilen ihres Logs.

Docker gibt der alten App eine Minute zum Beenden. Die App nutzt sie, um die Hintergrundjobs abzuschließen, die sie ausführt, und die Daten zu speichern, die sie hält. Ein Job, der gegen Ende dieser Minute noch läuft, wird angehalten, und die Warteschlange startet ihn nach einigen Minuten erneut.

Die zweite App braucht etwa eine Minute lang 512 MB freien Arbeitsspeicher. Ist weniger frei, sagt `npm start` das, die alte App wird zuerst beendet, und OneUptime antwortet erst wieder, wenn die neue bereit ist. Die Migrationen laufen dann beim Start der neuen App, und Docker gibt ihr 20 Minuten. Dauern sie länger, hält `npm run update` mit `dependency failed to start` an, und `npm run doctor` nennt die Migration, die noch läuft. Wenn sie fertig ist, führen Sie `npm start` aus, um den Rest zu starten.

Bevor es lädt, prüft `npm run update`, ob der Datenträger, auf dem Docker seine Images ablegt, Platz für die neuen hat: etwa so viel, wie die OneUptime-Images belegen, die jetzt laufen, und zusätzlich 2 GB für die Datenbanken. Ist weniger frei, hält es an, bevor es etwas ändert, und sagt, wie viel Sie freigeben müssen; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` aktualisiert trotzdem. Sobald das neue Release läuft, entfernt es die Images früherer Releases, die kein Container verwendet, damit sie den Datenträger nicht Update für Update füllen. Es entfernt nur Images von OneUptime, die kein Tag mehr haben, und die, die diese Installation ausgeführt hat, nie ein Image, das ein Container verwendet, und nie ein Volume. Ein Image mit Tag bleibt, solange eine andere Installation auf dem Server es noch brauchen kann, etwa eine angehaltene Staging-Kopie: Es wird genannt, mit dem `docker image rm`, das es entfernt, sobald nichts es mehr braucht. Um sie zu behalten, führen Sie `npm run update -- --keep-old-images` aus oder setzen `ONEUPTIME_KEEP_OLD_IMAGES=true` in `config.env`. `npm run cleanup` entfernt sie, wann immer Sie es ausführen.

`npm run update` prüft außerdem, bevor es etwas ändert, was das Laden der Images braucht, wie `npm start` es tut: Es warnt, wenn dieser Server über einen Proxy ins Internet geht und der Docker-Daemon keinen hat, und hält bei einer `IMAGE_REGISTRY` an, die Docker Compose ablehnt. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` überspringt diese Prüfungen. Schlägt das Laden fehl, sagt Docker, warum, und `npm run update` sagt, wo Sie danach stehen: Das Release, das lief, läuft weiter, und die Dateien dieses Ordners und `config.env` gehören jetzt zum neuen Release. Sobald Docker die Images laden kann, führen Sie `npm run update` erneut aus.

Bevor es etwas ändert, fragt `npm run update`, ob `npm run backup` ausgeführt werden soll. Sind die Backups der Enterprise Edition eingerichtet und geplante Backups eingeschaltet, lässt es stattdessen die laufende App PostgreSQL sichern, wenn das neue Release Datenbankmigrationen auszuführen hat, und wartet auf dieses Backup: Schlägt es fehl, hält das Update mit seinem Fehler an und ändert nichts. Ist `npm run backup` jede Nacht geplant und niemand am Terminal, um zu antworten, etwa in einem Cronjob, führt es zuerst `npm run backup` aus, es sei denn, das neue Release hat keine Migration auszuführen. `ONEUPTIME_SKIP_BACKUP=true npm run update` erstellt gar kein Backup, und `SKIP_PRE_UPGRADE_BACKUP=true npm run update` keines der Enterprise Edition.

`npm run upgrade` erledigt all das und mehr: Es hält an, bevor es etwas ändert, wenn `npm run doctor` etwas zu beheben findet, und sagt danach, was hinzugekommen und was weggefallen ist. Siehe [Upgrade mit einem Befehl](/docs/installation/upgrading#upgrade-mit-einem-befehl).

Der Wechsel auf eine neue Hauptversion (von 13 auf 14, zum Beispiel) kann mehr erfordern: Lesen Sie [OneUptime upgraden](/docs/installation/upgrading), bevor Sie beginnen.

`APP_TAG=release` in `config.env` lädt immer das neueste Release der Community Edition. Um auf einer Version zu bleiben, setzen Sie `APP_TAG` auf ihre Nummer, etwa `14.0.22`. Für die Enterprise Edition lauten die Tags `enterprise-release` und `enterprise-14.0.22`.

Um stattdessen dem stabilen Kanal zu folgen, setzen Sie `APP_TAG=stable` (`enterprise-stable` für die Enterprise Edition) und führen `npm run update` aus: Dieser Ordner folgt dann dem Branch `stable`, der das neueste Release enthält, das seit einer Woche ohne Fix-Release erschienen ist. [Release-Kanäle](/docs/installation/upgrading#release-kanäle) sagt mehr.

Um auf ein bestimmtes Release zu wechseln und dort zu bleiben, führen Sie `ONEUPTIME_UPDATE_TO=18.3.0 npm run update` aus: Es checkt die Dateien dieses Releases aus und setzt `APP_TAG` darauf, sodass die Images des Releases mit seinen eigenen Dateien laufen. `npm run update` hält an, bevor es etwas ändert, wenn das Update eine Hauptversion überspringen würde, und gibt diesen Befehl für jede Hauptversion der Reihe nach aus.

Auf einem Server ohne Internetzugang nimmt `npm run update` das Release aus einem Bundle, das `air-gap.sh` auf einer Maschine gespeichert hat, die GitHub und Docker Hub erreicht: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` prüft es, lädt seine Images und bringt die Dateien darauf, ohne `docker compose pull`. Kann `npm run update` GitHub nicht erreichen und hat kein Bundle, sagt es das und ändert nichts. `IMAGE_REGISTRY` in `config.env` lädt jedes Image aus Ihrer eigenen Registry statt von Docker Hub. Siehe [Docker Compose ohne Internetzugang](/docs/installation/air-gapped#docker-compose).

Eine Einstellung, die noch auf einem Standardwert steht, den ein späteres Release absichtlich geändert hat, ist kein Wert von Ihnen: `npm run update` setzt den neuen Standardwert oder sagt, was sich geändert hat, wo der neue Standardwert ändert, was OneUptime tut, wie [Einstellungen mit geändertem Standardwert](/docs/installation/upgrading#einstellungen-mit-geändertem-standardwert) auflistet. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` behält die Einstellungen, die es nennt.

Bevor es etwas sichert oder ein Image herunterlädt, listet `npm run update` die inkompatiblen Änderungen zwischen dem laufenden Release und dem, auf das es wechselt, mit dem Titel, den die Release Notes jedes Releases ihnen geben, und fragt an einem Terminal, ob es weitergehen soll, wie [Inkompatible Änderungen zwischen Releases](/docs/installation/upgrading#inkompatible-änderungen-zwischen-releases) sagt.

### PostgreSQL auf eine neuere Hauptversion bringen

Eine neue Installation betreibt PostgreSQL 17: `npm start` setzt `POSTGRES_VERSION=17` in `config.env`, bevor PostgreSQL zum ersten Mal startet. Eine Installation, deren `config.env` kein `POSTGRES_VERSION` hat, wie jede davor angelegte Installation, betreibt PostgreSQL 15, das am 11. November 2027 das Ende seines Lebenszyklus erreicht: „OneUptime-Zustand“ warnt ab sechs Monaten vor diesem Tag. PostgreSQL startet nicht auf Daten, die eine andere Hauptversion erstellt hat, daher genügt ein neues Image nicht: Die Daten ziehen mit einem Dump und einer Wiederherstellung um, was `npm run upgrade-postgres` erledigt. Sichern Sie zuerst und führen Sie es dann im Ordner `oneuptime` aus:

```bash
npm run backup
npm run upgrade-postgres
```

Es hält OneUptime an, sichert die Datenbank mit PostgreSQL 15 in den Backup-Ordner, startet PostgreSQL 17 auf einem neuen Volume, `oneuptime_postgres-17`, stellt den Dump darin wieder her und zählt auf beiden Seiten die Zeilen jeder Tabelle. Stimmen sie überein, setzt es `POSTGRES_VERSION=17` und `POSTGRES_VOLUME=postgres-17` in `config.env` und startet OneUptime auf PostgreSQL 17. Schlägt ein Schritt fehl, entfernt es das neue Volume und startet OneUptime wieder auf PostgreSQL 15 und dem Volume `oneuptime_postgres`, die Ihre Daten unverändert enthalten.

- OneUptime ist nicht erreichbar, während es läuft, so lange, wie der Dump und die Wiederherstellung dauern.
- Der Datenträger braucht Platz für den Dump und für eine zweite Kopie der Datenbank.
- Auf einem Server ohne Weg zu Docker Hub laden Sie das Image `postgres:17` zuerst mit `docker load`.
- Mit einem eigenen PostgreSQL (`DATABASE_HOST`) ändert es nichts: Aktualisieren Sie Ihres, wie sein Anbieter es beschreibt.
- Der eigenständige Schnellstart hat kein `npm run upgrade-postgres`: `compose.quickstart.yml` betreibt PostgreSQL 15.

Das Volume `oneuptime_postgres` und der Dump bleiben erhalten. Sobald OneUptime auf PostgreSQL 17 funktioniert, entfernen Sie das Volume mit `docker volume rm oneuptime_postgres`. Nach dem Umzug hält ein Zurückgehen auf ein Release von vor `POSTGRES_VERSION`, mit `npm run rollback` oder `ONEUPTIME_UPDATE_TO`, an, ohne etwas zu ändern: Dieses Release würde PostgreSQL 15 auf dem alten Volume starten, ohne das, was seitdem geschrieben wurde.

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

Nach `npm run upgrade-postgres` liegen die Daten von PostgreSQL im Volume `oneuptime_postgres-17`, und `oneuptime_postgres` behält die Daten von vor dem Umzug, bis Sie es entfernen.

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

Die neue Datei bringt außerdem jeden geänderten Standardwert für jede Einstellung mit, die Ihre `.env` weglässt, ohne die Warnungen, die `npm run update` vorher ausgibt: [Einstellungen mit geändertem Standardwert](/docs/installation/upgrading#einstellungen-mit-geändertem-standardwert) listet sie auf. Richtet Ihre `.env` den Schnellstart über TLS auf ein eigenes PostgreSQL aus, prüft OneUptime ab dem Release nach 18.4.0 das Zertifikat der Datenbank (`DATABASE_SSL_REJECT_UNAUTHORIZED` ist `true`) und verbindet sich nicht, wenn es die Prüfung nicht besteht. Legen Sie vor dem Update die CA, die es signiert hat, in `DATABASE_SSL_CA` in der `.env` ab, sofern keine öffentliche CA es signiert hat, oder setzen Sie dort `DATABASE_SSL_REJECT_UNAUTHORIZED=false`, um sich wie bisher ohne Prüfung zu verbinden.

Die Datenbankmigrationen des neuen Releases laufen beim Start der App: `up -d` wartet bis zu 20 Minuten auf sie und startet `ingress`, `probe-1` und `global-runner`, sobald die App bereit ist. Hält es mit `dependency failed to start` an, während `docker compose -f compose.quickstart.yml logs app` noch `Still applying` sagt, lassen Sie die Migration fertig laufen und führen Sie dann `docker compose -f compose.quickstart.yml up -d` erneut aus.

Bis 18.7 lief im Schnellstart ein Valkey, das Jobs in der Warteschlange und die Genehmigungen in Workflows hielt, auf die noch niemand geantwortet hatte. Das neue Release braucht keines. Wenn Sie von dort aktualisieren, übernimmt es selbst, was das alte Valkey noch hält, und `up -d` lässt dessen Container dafür weiterlaufen. Entfernen Sie den Container eine Stunde später:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

Soll im Schnellstart trotzdem ein Valkey laufen, setzen Sie in der `.env` `COMPOSE_PROFILES=ha` und `VALKEY_HOST=valkey`, oder `COMPOSE_PROFILES=clamav,ha`, wenn Sie auch ClamAV betreiben. Es hält nichts auf der Festplatte, daher beginnen die Zähler der Ratenbegrenzungen nach seinem Neustart von vorn. Setzen Sie dort auch `VALKEY_APPEND_ONLY=yes`, damit es sie in seinem Volume `valkey` behält. Das mitgelieferte ClamAV startet nur, wenn die `.env` `COMPOSE_PROFILES=clamav` enthält, und OneUptime prüft Uploads damit, sobald dort auch `CLAMAV_HOST=clamav` steht.

Die neue Datei bindet außerdem den Ordner `certs` neben ihr in den Ingress ein und die Datei, die `TRUSTED_CA_CERTIFICATES_FILE` nennt, in die App, den Ingress, die Sonde, den globalen Runner und den Doctor, wie die vollständige Installation: Ein eigenes Zertifikat und eine eigene Zertifizierungsstelle funktionieren dann über die `.env`. Fehlt der Ordner `certs`, legt Docker ihn leer an. Setzt Ihre `.env` bereits `TRUSTED_CA_CERTIFICATES_FILE`, das bisher keinen Container erreichte, legen Sie die Datei vor dem Update an ihren Platz: Solange sie fehlt, hält `up -d` mit Dockers `bind source path does not exist` an, bevor es einen Container ersetzt.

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

Er listet auf, was nicht stimmt, das Wichtigste zuerst, jede Zeile mit der genauen Lösung, und endet mit **Everything looks right.** oder der Zahl der Dinge, die zu beheben sind. Er prüft jeden Container und zeigt für jeden, der nicht läuft, die letzten Zeilen seines Logs, außerdem `config.env`, ob `HOST` diesen Server erreicht und ob ein Proxy davor den Hostnamen und `X-Forwarded-Proto` weitergibt, das Zertifikat, wenn `PROVISION_SSL` an ist, und den freien Speicherplatz. Er fragt auch OneUptime, was es über sich selbst sieht: PostgreSQL, ClickHouse und Valkey, die Migrationen, die Warteschlangen, Telemetrie, die es angenommen und dann verloren hat, und die Zeiten, in denen es am letzten Tag nichts empfangen hat, Telemetrie, die es gerade ablehnt, weil sein Puffer auf dem Datenträger oder der Arbeitsspeicher von Valkey fast voll ist, ob die Uhren von PostgreSQL, ClickHouse und Valkey mit seiner eigenen übereinstimmen, die Version und die Einrichtungsschritte des Servers, etwa E-Mail und Sonden. Eine Prüfung von OneUptime, die nicht laufen konnte, zählt nie als bestanden: Eine, deren eigenes Lesen fehlschlug, etwa eine Abfrage, deren Zeit ablief, ist mit ! und dem Grund markiert, und solange eine nicht laufen konnte, endet der Doctor damit, wie viele der Prüfungen des Servers nichts gefunden haben und wie viele nicht laufen konnten, nie mit **Everything looks right.** Jede dieser Prüfungen erhält ein paar Sekunden, sodass OneUptime innerhalb der 10 antwortet, die der Doctor wartet: Eine Datenbank, die Verbindungen annimmt, aber nicht rechtzeitig antwortet, ist mit ✗ als zu langsam markiert, und eine Prüfung, deren Zeit ablief, mit ! als eine, die nicht laufen konnte. Antwortet OneUptime dem Doctor gar nicht, etwa wenn eine Datenbank hängt, ist auch das mit ✗ markiert, mit dem Befehl, der das Log der App zeigt. Mit • markierte Zeilen sind wissenswert, aber kein Fehler, und werden nicht mitgezählt: welche Produkte auf diesem Server abgeschaltet sind und wo das festgelegt wurde, und die Prüfungen, die nicht laufen konnten, weil eine Datenbank, die sie brauchen, nicht antwortet. Ein Name in `SERVER_PRODUCTS`, den OneUptime nicht kennt, ist mit ! markiert, als einen Blick wert. `npm start` endet mit denselben Prüfungen und nennt nur, was Aufmerksamkeit braucht. Der Doctor warnt auch, wenn Docker nicht beim Hochfahren startet, sodass OneUptime nach einem Neustart nicht wieder da wäre, und markiert einen Server mit •, bei dem er das nicht feststellen kann.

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

In einem Skript nimmt `npm run doctor -- --fix --yes` sie alle ohne Nachfrage vor. `--fix` ändert nie `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` oder `SERVER_PRODUCTS`, entfernt nie ein Volume oder Daten, führt nie eine Migration aus, überspringt oder macht sie rückgängig, bringt OneUptime nie auf eine ältere Version und wechselt nie zum oder vom Low-RAM-Profil. Für diese sagt es, was zu tun ist.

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

Er gibt nichts aus, wenn alles in Ordnung ist, und sonst, was Aufmerksamkeit braucht, das Schlimmste zuerst, jeweils mit der Behebung. `--fix` läuft nicht mit `--json` oder `--quiet`, da es vor jeder Behebung fragt, und `--bundle` ebenso wenig, dessen Archiv den Bericht enthält, den sie nicht ausgeben. Auf Kubernetes tun `diagnose.sh --json` und `diagnose.sh --quiet` dasselbe, und beim eigenständigen Schnellstart sein Doctor, mit `-T`, damit Docker Compose ihm kein Terminal gibt: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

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

Wenn das Projekt des Monitors [bei jeder Anfrage ein Geheimnis verlangt](/docs/monitor/incoming-request-monitor#bei-jeder-anfrage-ein-geheimnis-verlangen) oder ein anderer Dienst ein Bearer-Token erwartet, setzen Sie auch dieses Geheimnis:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

Jede Anfrage trägt es dann als `Authorization: Bearer`, und keine andere Adresse bekommt es. Ohne Geheimnis oder mit einem falschen antwortet ein solches Projekt mit `401`, und **OneUptime-Zustand** meldet es.

### Seine Adresse prüfen

`https://<HOST>/status/health` antwortet mit `200`, solange auf **OneUptime-Zustand** nichts zu beheben ist, und mit `503`, solange etwas zu beheben ist oder OneUptime es nicht feststellen kann. Die Adresse braucht keine Anmeldung und sagt daher nicht mehr als `ok`, `degraded` oder `unknown`. Richten Sie einen HTTP-Monitor darauf. Um jeweils einen Teil zu überwachen:

| Adresse | Antwortet mit `200`, solange Folgendes gilt |
| --- | --- |
| `/status/health` | Auf **OneUptime-Zustand** ist nichts zu beheben. |
| `/status/ready` | Die App ist bereit und erreicht PostgreSQL. |
| `/status/database` | PostgreSQL antwortet. |
| `/status/global-cache` | Valkey antwortet, oder OneUptime läuft ohne Valkey. |
| `/status/analytics-database` | ClickHouse antwortet. |

Eine Adresse antwortet nur, solange der Server antwortet: Ist der ganze Server ausgefallen, zeigt das nur das Ausbleiben des Heartbeats. Verwenden Sie beides.

Die Hintergrundjobs von OneUptime prüfen alle 5 Minuten, was es über sich selbst sieht, und bewahren ihre Ergebnisse 90 Tage lang auf. **OneUptime-Zustand** zeigt die letzte Prüfung, mit dem Zeitpunkt, seit dem jedes Problem besteht, und dem, was sich in den letzten 24 Stunden erledigt hat, und seine Seite „Verlauf“ zeigt die letzten 30 Tage: wann jedes Problem begann, wann es sich erledigte und für jeden Tag den Anteil der Prüfungen, die nichts zu beheben fanden. Der Verlauf zeigt auch, was sich auf dem Server geändert hat: jeden gestarteten `app`- oder `worker`-Prozess mit der Version, die er betreibt, jeden Versionswechsel, jeden Migrationslauf und jedes Speichern der Servereinstellungen, mit den Namen der Einstellungen und wer sie gespeichert hat, nie mit ihren Werten. Ein Problem, das innerhalb von 2 Stunden nach einem Versionswechsel, einer Änderung der Einstellungen oder einem Migrationslauf begann, wird zusammen damit angezeigt. Ist die letzte Prüfung älter als 15 Minuten, sagen beide Seiten das: Prüfen Sie, ob der Dienst `app` oder der Dienst `worker` des Scale-Overlays läuft. „Erneut prüfen“ auf der Seite, `npm run doctor` und `diagnose.sh` prüfen immer sofort.

Beim Start wartet die App auf PostgreSQL, bis es antwortet, statt neu zu starten. ClickHouse und, wo sie eines nutzt, Valkey haben ein paar Sekunden Zeit zu antworten. Danach startet sie ohne sie: Monitore, Vorfälle und Bereitschaftsalarmierungen laufen weiter, und `/status/ready` und **OneUptime-Zustand** nennen den Dienst, der fehlt. Bei jedem neuen Versuch schreibt sie in ihr Log, auf welchen sie wartet, warum und was Sie prüfen sollten. Der Doctor zeigt dieselbe Ursache:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Beheben Sie, was die Zeile nennt, und führen Sie dann `npm start` aus. Soll die App stattdessen nach einer bestimmten Zeit aufhören, setzen Sie `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` auf diese Zeit in Millisekunden.

Ein Fehler, den der Code der App nicht behandelt (eine Panic), beendet die Anfrage oder den Job, in dem er auftrat, und die App läuft weiter: Die Anfrage wird mit einem Fehler beantwortet, und der Job wird erneut versucht wie jeder Job, der fehlschlägt. Nur wenn der Fehler einen Teil beendet, ohne den die App nicht auskommt, etwa den, der die Jobs aus der Warteschlange holt, schließt die App in bis zu 10 Sekunden ab, was sie noch kann, und beendet sich mit Code 1, und Docker startet sie wieder. Ihr Log hat eine Zeile mit `panicked at`, die sagt, wo im Code der Fehler auftrat. `npm run doctor -- --logs` zeigt sie.

## Fehlerbehebung

Beginnen Sie mit `npm run doctor`: Es nennt die meisten der folgenden Probleme mit ihrer Lösung.

Wenn Sie um Hilfe bitten, in einem GitHub-Issue oder unter [oneuptime.com/support](https://oneuptime.com/support), hängen Sie das eine Archiv an, das `npm run doctor -- --bundle` im Ordner `oneuptime` schreibt, `oneuptime-support-<host>-<UTC time>.tar.gz`. Es enthält, was der Doctor sagt, `docker compose ps`, den Zustand jedes Containers aus `docker inspect`, die letzten 1.000 Zeilen des Logs jedes Dienstes, `config.env` mit dem Wert jedes Geheimnisses ersetzt durch `[redacted]` und die Versionen von OneUptime, Docker und den Images; wenn OneUptime antwortet, auch sein eigenes Support-Paket und seine Prüfungen. Es wird auch geschrieben, während OneUptime ausgefallen ist, nur Sie können es lesen, und es wird nirgendwohin gesendet: Sie hängen es selbst an. Die Logs können trotzdem Ihre Benutzer nennen und was diese überwachen, lesen Sie es daher, bevor Sie es weitergeben.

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

:::details OneUptime-Zustand meldet, dass PostgreSQL-Abfragen auf eine Sperre warten
**OneUptime-Zustand** zählt die Abfragen, die länger als 30 Sekunden auf eine Sperre gewartet haben, und nennt die Sitzung, die sie hält: ihre Prozess-ID, Anwendung, Benutzer, Adresse und Zustand, etwa `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Fünf solche Wartevorgänge sind zu beheben, und einer, der länger als 5 Minuten gewartet hat, ist einen Blick wert. Ein Warten auf eine der eigenen Advisory Locks von OneUptime zählt nie: Ein Replikat wartet auf eine, während ein anderes die Migrationen ausführt, und Schreibvorgänge, die an die Limits eines Projekts gebunden sind, wechseln sich absichtlich ab.

Die übliche Ursache ist eine Sitzung, die in einer Transaktion stehen geblieben ist, etwa ein nach `BEGIN` offen gelassenes `psql`. Beenden Sie sie mit der Prozess-ID, die der Befund nennt. Ihre offene Transaktion wird zurückgerollt:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Beenden Sie nie eine Sitzung, die eine Migration ausführt: Der Befund sagt, wann die Sitzung, die die Sperre hält, eine von OneUptime ausführt, und die Abfragen laufen weiter, sobald sie fertig ist.
:::

:::details OneUptime-Zustand meldet, dass eine PostgreSQL-Transaktion seit Stunden offen ist
Die eigenen Sitzungen von OneUptime können eine Transaktion nicht lange offen halten. Ein anderer Client seiner Datenbank kann es: ein nach `BEGIN` offen gelassenes `psql`, ein langer `pg_dump`, ein Reporting-Tool, eine vorbereitete Transaktion, die niemand committet hat, oder ein Replikations-Slot, dessen Standby oder Consumer zurückgefallen ist. Vacuum kann keine Zeile entfernen, die eine solche Transaktion noch sehen könnte, daher wachsen Tabellen und ihre Indizes, und Abfragen werden langsamer.

**OneUptime-Zustand** nennt, was eine Transaktion länger als eine Stunde offen gehalten hat: die Sitzung, mit ihrer Prozess-ID, Anwendung, Benutzer, Adresse und Zustand; die vorbereitete Transaktion, mit ihrer gid; oder den Replikations-Slot. Nach 6 Stunden, oder sobald sie Vacuum um mehr als 100 Millionen Transaktions-IDs zurückhält, ist sie zu beheben. Ein Backup oder eine Wiederherstellung, etwa der `pg_dump` von `npm run backup`, wird als solches genannt: Lassen Sie es fertig laufen, sofern es nicht hängt. Beenden Sie nie eine Sitzung, die eine Migration von OneUptime ausführt.

Beenden Sie eine Sitzung mit der Prozess-ID, die der Befund nennt. Ihre offene Transaktion wird zurückgerollt:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

„OneUptime-Zustand“ nennt außerdem eine Tabelle mit mehr als einer Million toter Zeilen, über einem Fünftel ihrer lebenden Zeilen, die Vacuum seit einem Tag nicht bereinigt hat. Sobald nichts Vacuum zurückhält, führen Sie Vacuum für die Tabelle aus, die der Befund nennt:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Wenn es wieder geschieht, prüfen Sie, ob Autovacuum eingeschaltet ist, für PostgreSQL und für diese Tabelle.
:::

:::details OneUptime-Zustand meldet, dass PostgreSQL, ClickHouse oder Valkey nicht antwortet
**OneUptime-Zustand** sagt warum, mit der ersten Zeile des Fehlers: Die Verbindung wurde abgelehnt, der Hostname wird nicht aufgelöst, TLS schlug fehl, die Authentifizierung schlug fehl, die Datenbank existiert nicht, der Datenspeicher hat alle Clients, die er zulässt, er startet noch, oder er kann nicht auf seinen Datenträger schreiben. Die Behebung nennt die Einstellungen in `config.env`, die zu ändern sind, etwa `DATABASE_PASSWORD` für ein falsches PostgreSQL-Passwort, dann `npm start`. Ein Passwort oder ein Verbindungsstring im Fehler wird nie angezeigt.

PostgreSQL kann antworten, während die Abfragen von OneUptime fehlschlagen: Jede Verbindung des eigenen Pools von OneUptime ist belegt, durch langsame oder blockierte Abfragen, sodass jede Abfrage auf eine wartet und fehlschlägt. „OneUptime-Zustand“ öffnet dann eine eigene Verbindung, außerhalb des Pools, und sagt, dass der Pool voll ist, während PostgreSQL antwortet. Seine Befunde zu PostgreSQL-Sperren und langen Transaktionen nennen die Sitzungen, die im Weg sind: Beenden Sie diese zuerst. Ein Pool, der zu Beginn und am Ende der Prüfung voll war, mit wartenden Abfragen, ist einen Blick wert, auch während seine Abfragen noch durchkommen.

Der Pool jedes Containers hält `DATABASE_MAX_OPEN_CONNECTIONS` Verbindungen, standardmäßig 50. Braucht OneUptime mehr, erhöhen Sie es in `config.env` innerhalb von `max_connections` von PostgreSQL (`POSTGRES_MAX_CONNECTIONS`, standardmäßig 500), mit Platz für den Pool jedes Containers, und führen Sie dann `npm start` aus.
:::

:::details Der Datenträger von PostgreSQL füllt sich
Das mitgelieferte PostgreSQL legt seine Daten im Volume `postgres` ab, auf dem eigenen Datenträger des Servers, den die Prüfung des ClickHouse-Datenträgers bereits überwacht. Hat PostgreSQL einen eigenen Datenträger, setzen Sie `POSTGRES_VOLUME_SIZE_BYTES` in `config.env` auf seine Größe (`500G`, `500Gi` oder Bytes) und führen `npm start` aus: **OneUptime-Zustand** sagt dann, wie voll er ist, mit jeder Datenbank und dem WAL, einen Blick wert ab 80 % Belegung und zu beheben ab 90 %, und **Zustand > Kapazität** schickt den Master-Admins ebenfalls eine E-Mail. Setzen Sie es erneut, wenn Sie den Datenträger vergrößern.

Ein Replikations-Slot, den nichts nutzt – ein entfernter Standby, ein angehaltenes Backup- oder Change-Data-Capture-Tool –, behält jedes WAL-Segment seit seiner letzten Nutzung. „OneUptime-Zustand“ nennt einen, der mehr als 1 GB behält, mit dem Befehl, der ihn löscht. Löschen Sie ihn nur, wenn nichts ihn mehr braucht:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Lehnt PostgreSQL einen Schreibvorgang ab, weil sein Datenträger voll ist, sagt „OneUptime-Zustand“ das noch 10 Minuten nach dem letzten, ob die Größe gesetzt ist oder nicht, und sagt, sobald PostgreSQL nicht mehr antwortet, dass sein Datenträger es angehalten hat.
:::

:::details Sie brauchen die DEBUG-Zeilen eines Dienstes
Öffnen Sie im Admin Dashboard **OneUptime-Zustand > Diagnoseprotokolle** und erhöhen Sie die Protokollstufe eines Dienstes: der App, des Workers (mit ihm die kritischen Worker), des Telemetrie-Writers, der globalen Sonden oder des globalen Runners. Wählen Sie eine Stufe und wie lange: 15 Minuten, 1 Stunde oder 4 Stunden. Nichts startet neu, sodass das, was Sie debuggen, so bleibt, wie es ist. Die App, der Worker und der Telemetrie-Writer protokollieren innerhalb von 10 Sekunden auf dieser Stufe; die mitgelieferten Sonden und der globale Runner ab ihrer nächsten Rückmeldung, innerhalb einer Minute. Jeder kehrt von selbst zu `LOG_LEVEL` zurück, wenn die Zeit um ist oder wenn Sie **Jetzt zurück zu LOG_LEVEL** wählen. **Zustandsprotokoll** hält fest, wer welche Stufe erhöht hat und wann sie zurückging. DEBUG-Zeilen können sensible Daten enthalten, erhöhen Sie die Stufe daher nur so lange, wie Sie sie brauchen.

Um einen Dienst dauerhaft auf einer eigenen Stufe zu halten, setzen Sie seine Variable in `config.env` und führen `npm start` aus: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` oder `GLOBAL_RUNNER_LOG_LEVEL` und mit `docker-compose.scale.yml` `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` und `TELEMETRY_WRITER_LOG_LEVEL`. Ist sie leer, folgt jeder `LOG_LEVEL`.
:::

:::details Eine Fehlermeldung nennt eine Referenz
Die Referenz, etwa `1a2b3c4d`, ist der Anfang der ID der Anfrage, die fehlgeschlagen ist, und die Antwort von OneUptime auf diese Anfrage nennt die ganze ID in ihrem Header `X-Request-Id`. Der Ingress und die App schreiben die ID beide in ihre Zeilen zu der Anfrage: der Ingress am Ende seiner Zugriffszeile, als `req=` und die ID, und die App nach Uhrzeit und Stufe jeder Zeile, die sie beim Beantworten schreibt, als `[ref 1a2b3c4d]`. Zu einer fehlgeschlagenen Anfrage schreibt die App außerdem eine Zeile, die sagt, welche Anfrage es war und was schiefging, sodass eine Suche in beiden Logs nach der Referenz zeigt, was warum fehlgeschlagen ist:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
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

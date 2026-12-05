# Architektur

Eine selbst gehostete OneUptime-Installation besteht aus einer Handvoll Container: einem Ingress, über den jede Anfrage hereinkommt, einem App-Image, das die Arbeit erledigt, Sonden, die die Prüfungen Ihrer Monitore ausführen, und drei Datenspeichern. Diese Seite zeigt, wie sie zusammenspielen, was jeder Teil tut und welche Verbindungen Ihr Netzwerk überqueren.

```mermaid title="Eine selbst gehostete OneUptime-Installation"
flowchart TB
    People["Menschen<br/>und Browser"]
    Senders["Telemetrie-Sender:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>Syslog, Agenten"]
    Targets["Was Sie<br/>überwachen:<br/>intern und<br/>öffentlich"]
    subgraph Install["Ihr Netzwerk"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["App<br/>Dashboards,<br/>Statusseiten,<br/>API, Ingest,<br/>Hintergrundjobs"]
        Runner["Globaler<br/>Runner"]
        Probe["Sonden"]
        subgraph Data["Datenspeicher"]
            direction LR
            Postgres[("PostgreSQL<br/>Konfiguration<br/>und Zustand")]
            ClickHouse[("ClickHouse<br/>Logs, Metriken,<br/>Traces")]
            Valkey[("Valkey<br/>Cache und<br/>Warteschlangen")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"Jobs übernehmen,<br/>Ergebnisse<br/>senden"| App
    Probe -->|"Arbeit<br/>abholen,<br/>Ergebnisse<br/>senden"| App
    Probe -->|"HTTP, TCP, Ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Was das zeigt

- Menschen erreichen OneUptime über den **Ingress**, der TLS terminiert und jede Anfrage an die App weiterleitet: das Dashboard, die Statusseiten, die API und jeden Ingest-Endpunkt, an den Telemetrie gesendet wird.
- Die **App** liest und schreibt ihren Zustand in PostgreSQL, speichert Telemetrie in ClickHouse und nutzt Valkey (den BSD-lizenzierten Fork von Redis 7.2) als Cache und für die Warteschlangen, die ihre Hintergrundjobs abarbeiten.
- **Sonden** können in Ihrem Cluster laufen (empfohlen) und/oder an anderer Stelle in Ihrem Netzwerk. Sie können Folgendes überwachen:
  - Interne/private Dienste hinter Ihrer Firewall.
  - Externe/öffentliche Ressourcen im Internet.
- Sondenergebnisse werden an die App gesendet, in Valkey eingereiht und von den Hintergrundjobs in Ihre Datenspeicher geschrieben. Eine Sonde an anderer Stelle in Ihrem Netzwerk erreicht die App über den Ingress, unter Ihrer OneUptime-URL.
- Telemetrie (Metriken, Traces, Logs und mehr) wird von derselben App aufgenommen und in ClickHouse gespeichert.

> [!NOTE]
> Wenn Sie statt der mitgelieferten Datenbanken ein externes PostgreSQL, Valkey (oder Redis) oder ClickHouse verwenden, verbindet sich die App stattdessen mit Ihren externen Endpunkten. Der logische Ablauf bleibt derselbe.

## Die Komponenten

| Komponente | Docker-Compose-Dienst | Helm-Chart | Was sie tut |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Terminiert TLS, bedient Ihren Hostnamen und die Domains Ihrer Statusseiten und leitet jede Anfrage an die App weiter. |
| App | `app` | `app` | Das Dashboard, die Statusseiten, die API- und Ingest-Endpunkte und, sofern Sie sie nicht abtrennen, die Hintergrundjobs. |
| Worker | Teil von `app` | `worker` (standardmäßig aus) | Die Hintergrundjobs in eigenen Pods, damit aufwendige Warteschlangenverarbeitung nie mit API-Anfragen konkurriert. |
| Kritischer Worker | Teil von `app` | `criticalWorker` (ab dem mittleren Skalierungsprofil an) | Bereitschaftsalarmierungen und Eskalationen, die Ergebnisse der Sonden, die Auswertungen der Telemetrie-Monitore und die Folgeschritte neuer Vorfälle, in eigenen Pods, damit eine Flut von Telemetrie sie nicht verlangsamen kann. |
| Telemetrie-Writer | Teil von `app` | `telemetryWriter` (standardmäßig aus) | Eine Stufe fester Größe, die jeden ClickHouse-Insert ausführt, damit die Inserts begrenzt bleiben, wie weit die Worker auch skalieren. |
| Sonde | `probe-1` | `probes` | Führt Monitorprüfungen aus und sendet die Ergebnisse zurück. Jede mitgelieferte Sonde ist eine globale Sonde, die alle Projekte nutzen können. |
| Globaler Runner | `global-runner` | `globalRunner` | Ein [globaler Runner](/docs/runbooks/agents#globale-runner): Er führt die JavaScript-Schritte jedes Projekts aus, das keinen eigenen Runner wählt, jeden in einer Sandbox, die nur das Internet erreicht, und die Codekorrekturen von OneUptime AI in jedem Code-Repository, das keinen wählt. Er hat seinen eigenen Schlüssel und sonst nichts vom Server. Bash-, SSH- und kubectl-Schritte laufen auf [Runnern](/docs/runbooks/agents), die Sie dort installieren, wo sie laufen sollen. |
| PostgreSQL | `postgres` | `postgresql` oder `postgresOperator.cnpg` | Projekte, Monitore, Incidents, Benutzer und alle anderen Einstellungen und Zustände. |
| ClickHouse | `clickhouse` | `clickhouse` oder `clickhouseOperator.altinity` | Logs, Metriken, Traces, Ausnahmen, Profile und Monitor-Logs. |
| Valkey | `valkey` | `valkey` | Der Cache, die Job-Warteschlangen und kurzlebiger Zustand wie ausstehende Push-Belege. |
| ClamAV | `clamav` | `clamav` (standardmäßig aus) | Prüft die Dateien, die Personen senden, auf Malware, bevor sie gespeichert werden. Läuft nur, wenn Sie es einschalten: `COMPOSE_PROFILES=clamav` mit Docker Compose, `clamav.enabled` mit Helm. |

Alle Rollen der App sind dasselbe Image: Docker Compose führt sie in einem `app`-Container aus, und das Helm-Chart kann den Worker und den Telemetrie-Writer als eigene Deployments ausführen. Wie Sie jede Stufe dimensionieren, steht unter [Dimensionierung und Kapazitätsplanung](/docs/installation/sizing).

## Verbindungen aus Ihrem Netzwerk heraus

Vier Verbindungen werden aufgebaut, solange Sie keine Einstellung ändern:

- Einmal am Tag fragt die App die API von GitHub (`api.github.com`), ob eine neuere Version erschienen ist. Außerdem liest sie die von OneUptime veröffentlichten Sicherheitshinweise, damit Ihre Master-Admins erfahren, wenn einer davon die Version betrifft, die Sie betreiben ([Update- und Sicherheitsprüfungen](/docs/self-hosted/update-checks)). Abschalten lässt sich das mit `updateCheck.disabled: true` im Helm-Chart oder mit `DISABLE_UPDATE_CHECK=true` in `config.env` bei Docker Compose.
- Einmal am Tag meldet die App die Adresse Ihrer Installation und die laufende Version an `oneuptime.com`, damit OneUptime weiß, welche Installationen noch eine Version mit einer Sicherheitslücke ausführen. Über Ihre Benutzer, Projekte oder Monitoring-Daten wird nichts gesendet. Abschalten lässt sich das mit `instanceCheckIn.disabled: true` im Helm-Chart oder mit `DISABLE_INSTANCE_CHECK_IN=true` in `config.env` bei Docker Compose.
- Registriert sich jemand mit aktiviertem „Benachrichtigen Sie mich über Sicherheitsupdates und neue Versionen“ (so ist es voreingestellt), gehen Name und E-Mail-Adresse der Person, eine angegebene Firma und Telefonnummer sowie Adresse und Version Ihrer Installation an `oneuptime.com`. Deaktivieren Sie das Kästchen in einem Netzwerk ohne Internetzugang. Ist der tägliche Aufruf oben ausgeschaltet, bietet das Formular das Kästchen nicht mehr an, und es wird nichts gesendet.
- Unter Kubernetes greifen Sonden nach dem DNS Ihres Clusters auf die öffentlichen Resolver `8.8.8.8` und `1.1.1.1` zurück. Setzen Sie `dnsConfig.nameservers` auf `[]`, damit jede Abfrage bei Ihrem eigenen DNS bleibt.

Alles andere baut nur dann Verbindungen nach außen auf, wenn Sie es einschalten, und zu jedem gibt es eine Seite, die die genauen freizugebenden Adressen nennt:

| Ausgehende Verbindung | Wofür | Mehr dazu |
| --- | --- | --- |
| E-Mail (SMTP oder die API von SendGrid) | Benachrichtigungen und Einladungen | [SMTP](/docs/emails/smtp) |
| Twilio | SMS und Telefonanrufe | [Twilio-Integration](/docs/self-hosted/twilio-integration) |
| Das Push-Relay von OneUptime oder Expo | Mobile Push-Benachrichtigungen | [Push-Benachrichtigungen](/docs/self-hosted/push-notifications) |
| Slack und Microsoft Teams | Benachrichtigungen und Aktionen im Workspace | [Slack-Integration](/docs/self-hosted/slack-integration) |
| Ein LLM-Anbieter, etwa OpenAI, Anthropic, Microsoft Foundry oder ein Modell, das Sie selbst betreiben | OneUptime AI | [LLM-Anbieter](/docs/ai/llm-provider) |
| `oneuptime.com` | Eine Enterprise-Lizenz online aktivieren | [Enterprise Edition](/docs/self-hosted/enterprise) |
| Let's Encrypt | Zertifikate, die OneUptime selbst bestellt: für die Adresse Ihrer Installation mit `PROVISION_SSL=true` (`ssl.provision` im Helm-Chart) und für eigene Domains von Statusseiten | [Zertifikate für Statusseiten](/docs/status-pages/branding-and-domains#ssl-zertifikate) |
| Signatur-Updates von ClamAV, von `database.clamav.net` | Malware-Prüfung der Dateien, die Personen senden, sobald Sie das mit OneUptime gelieferte ClamAV einschalten | [Malware-Prüfung](/docs/forms/sharing-and-security#malware-prüfung) |

Verbindungen in die andere Richtung – SendGrid, das eingehende E-Mails zustellt, oder Slack und Microsoft Teams, die zurückrufen – setzen voraus, dass der Ingress aus dem Internet erreichbar ist. Welche privaten Adressen die App und die Sonden erreichen dürfen, entscheiden Sie: siehe [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access).

Das Logo von OneUptime steckt in jeder E-Mail, die OneUptime versendet, selbst. Es wird also auch in einem Netzwerk ohne Internetzugang angezeigt, und beim Öffnen einer E-Mail wird kein anderer Host danach gefragt. Ein Logo, das Sie selbst hochladen, steckt ebenfalls in der E-Mail selbst: Ihr eigenes Logo, wenn es ein PNG, JPEG oder GIF ist, und das Logo einer Statusseite, wenn es ein PNG, JPEG, GIF, WebP oder SVG ist; OneUptime macht daraus ein Bild in der Größe des E-Mail-Kopfes. Alle anderen Bilder, die Sie hochladen, werden von Ihrer OneUptime-URL geladen; wer diese E-Mails liest, muss sie also erreichen können. Das gilt auch für das SVG-Logo einer Statusseite, dessen Schriftzug aus Text statt aus Formen besteht.

## Nächste Schritte

:::cards
- [Docker Compose](/docs/installation/docker-compose): Alle Komponenten auf einer Maschine installieren.
- [Dimensionierung und Kapazitätsplanung](/docs/installation/sizing): Wie viel CPU, Arbeitsspeicher und Speicherplatz jede Stufe braucht.
- [Eigene Sonden](/docs/probe/custom-probe): Eine Sonde in einem anderen Netzwerk betreiben.
- [Enterprise Edition](/docs/self-hosted/enterprise): Was die Enterprise-Images hinzufügen und wie die Lizenzierung funktioniert.
:::

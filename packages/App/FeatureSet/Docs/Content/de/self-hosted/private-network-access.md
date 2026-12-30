# Zugriff auf private Netzwerke

OneUptime verweigert bestimmte ausgehende Anfragen an Hosts, die in einen privaten, Loopback- oder Link-Local-Bereich aufgelöst werden. Wenn Sie schon versucht haben, einen Workflow auf ein internes Tool zu richten, kennen Sie die Meldung:

> Webhook URL resolves to a private, loopback, or link-local address and is not allowed

Für das gehostete Produkt ist diese Voreinstellung richtig: Dort kann sich jeder registrieren, und ein Webhook-Ziel ist nicht vertrauenswürdige Eingabe. Auf einer selbst gehosteten Instanz steht sie etwas Alltäglichem im Weg: eine Warnung an ein selbst gehostetes Mattermost, Jira oder Ticketsystem zu senden, das nur in Ihrem eigenen Netzwerk existiert.

Diese Seite erklärt, wie Sie das bewusst und eng begrenzt erlauben. Drei Schalter entscheiden darüber, jeder für seine eigene Art von Verbindung, und sie werden auf verschiedenen Maschinen konfiguriert:

| Was Sie intern erreichen möchten | Wo die Einstellung liegt | Standard bei einer selbst gehosteten Installation |
| --- | --- | --- |
| Workflows, Projekt-Webhooks, Benutzer-Webhooks der Bereitschaft | Die Umgebung des **API-Servers** | Private Adressen verweigert |
| Datenquellen, LLM-Anbieter, SMTP-Server, OIDC-Discovery und andere Verbindungen | Die Umgebung des **API-Servers** | Private Adressen erlaubt |
| **Monitore** vom Typ API, Website, Externe Statusseite, Benutzerdefinierter JavaScript-Code und Synthetischer Monitor | Die eigene Umgebung der **Sonde** | Private Adressen verweigert |

```mermaid title="Drei Schalter, jeder für seine eigene Art von Verbindung"
flowchart LR
    subgraph Server["Der OneUptime-Server"]
        direction TB
        Webhooks["Workflows<br/>und Webhooks"]
        Outbound["Datenquellen,<br/>LLM-Anbieter,<br/>SMTP und andere<br/>Verbindungen"]
    end
    subgraph Probe["Jede Sonde"]
        Monitors["Monitore vom Typ<br/>API, Website,<br/>Externe Statusseite,<br/>Benutzerdefinierter<br/>JavaScript-Code und<br/>Synthetischer Monitor"]
    end
    Private["Ihr privates<br/>Netzwerk"]
    Webhooks -->|"standardmäßig aus"| Private
    Outbound -->|"standardmäßig an"| Private
    Monitors -->|"standardmäßig aus"| Private
```

Netzwerknahe Monitortypen wie Ping, Port, SSL-Zertifikat, DNS, DNSSEC, SNMP / Netzwerkgerät, SQL-Abfrage, Datenbankzustand und Network Path nutzen ihre eigenen Transporte. Die Einstellung auf dieser Seite regelt die Anfragen, die beliebige Antwortinhalte an ein Projekt zurückgeben: die von Monitoren vom Typ API, Website, Externe Statusseite, Benutzerdefinierter JavaScript-Code und Synthetischer Monitor, die des Browsers eines synthetischen Monitors ebenso wie die HTTP-Anfragen seines Skripts.

:::cards
- [Webhooks und Workflows](#webhooks-und-workflows): Einem Webhook erlauben, in Ihr Netzwerk zu senden.
- [Andere ausgehende Verbindungen](#andere-ausgehende-verbindungen): Datenquellen, LLM-Anbieter und Mailserver.
- [Sonden und Monitore](#sonden-und-monitore): Eine Sonde private Sites prüfen lassen.
- [Prüfen, ob es funktioniert](#prüfen-ob-es-funktioniert): Lesen, welchen Schalter eine Ablehnung nennt.
:::

## Was blockiert ist und was sich freigeben lässt

Blockierte Ziele fallen in zwei Stufen.

| Stufe | Bereiche | Lässt es sich erlauben? |
| --- | --- | --- |
| **Privat** | RFC-1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), CGNAT (`100.64.0.0/10`), IPv6 Unique-Local (`fc00::/7`) und Site-Local (`fec0::/10`) | Ja |
| **Verboten** | Loopback (`127.0.0.0/8`, `::1`), die unspezifizierte Adresse, Link-Local (`169.254.0.0/16`, `fe80::/10`), Multicast, reservierte Bereiche, Broadcast sowie die Namen `localhost` und `metadata.google.internal` | Nur indem Sie den genauen Host oder CIDR in der Webhook-Allowlist nennen. Für Monitore nie. |

Der Cloud-Metadaten-Endpunkt `169.254.169.254` liegt aus gutem Grund in der verbotenen Stufe. Auf einer Cloud-VM gibt er die IAM-Zugangsdaten der Instanz an alles heraus, was von der Maschine aus eine HTTP-Anfrage stellen kann; keine pauschale Einstellung wird ihn deshalb je öffnen.

IPv6-Schreibweisen, die ein IPv4-Ziel in sich tragen – IPv4-mapped (`::ffff:10.0.0.5`), IPv4-kompatibel (`::10.0.0.5`), NAT64, 6to4, Teredo –, werden, wie auch immer sie geschrieben sind, nach der IPv4-Adresse eingestuft, die sie erreichen; sie lassen sich also nicht nutzen, um eine verbotene Adresse an einer Freigabe der privaten Stufe vorbeizuschmuggeln.

## Webhooks und Workflows

Diese Ziele sind abgedeckt, weil das Ziel eine URL ist, die ein authentifiziertes Mitglied Ihres Projekts geschrieben hat:

- **API**-Komponenten in Workflows (GET / POST / PUT / PATCH / DELETE)
- Die **Mattermost**-Komponente in Workflows
- HTTP-Anfragen der Workflow-Komponente **Custom JavaScript**
- Projekt-Webhook-Benachrichtigungen (Incidents, Warnungen, Monitore, Bereitschaft, geplante Wartung, Statusseiten-Ereignisse)
- **Benutzer-Webhooks** der Bereitschaft
- Push-Server von Telefonen, die ihre Alarme über [UnifiedPush](/docs/self-hosted/push-notifications#push-ohne-internetzugang-mit-unifiedpush) bekommen
- Webhook-Abonnenten von Statusseiten, die Ihr Team im Dashboard, mit einem API-Schlüssel oder per Workflow hinzufügt
- Webhooks der Seite **Beim Absenden** eines Formulars

**Nicht** abgedeckt, und das wird auch so bleiben: **Webhook-Abonnenten, die sich auf einer Statusseite eintragen**. Jeder Besucher einer öffentlichen Statusseite kann einen eintragen; dieses Ziel zu lockern ließe also jeden im Internet Ihren Server in Ihr privates Netzwerk POSTen. Deren Webhooks erreichen nur öffentliche Adressen, auch nachdem jemand aus Ihrem Team einen davon bearbeitet hat. Das ist nicht konfigurierbar.

Ausgehende Verbindungen, die keine Webhooks sind – externe Datenquellen, LLM-Anbieter, SMTP-Server (die SMTP-Einstellungen eines Projekts und die Workflow-Komponente **Email**), SMTP-OAuth-Token-Endpunkte, OIDC-Discovery und HTTP-Schritte in Runbooks –, regelt getrennt davon `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, und bei selbst gehosteten Installationen erlauben sie private Bereiche bereits. Siehe [Andere ausgehende Verbindungen](#andere-ausgehende-verbindungen).

### Den API-Server konfigurieren

Setzen Sie eine oder beide dieser Variablen auf dem API-Server und starten Sie ihn neu. Sie sind standardmäßig aus, sodass sich eine Instanz, die keine von beiden setzt, genau wie vorher verhält.

| Variable | Helm-Wert | Was sie erlaubt |
| --- | --- | --- |
| `ALLOW_PRIVATE_NETWORK_WEBHOOKS` | `webhooks.allowPrivateNetwork` | Die gesamte private Stufe, wenn auf `true` gesetzt. |
| `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` | `webhooks.privateNetworkAllowlist` | Die Hosts und CIDRs, die sie nennt, egal in welcher Stufe. |

:::tabs
@tab Docker Compose
```bash title="config.env"
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
PRIVATE_NETWORK_WEBHOOK_ALLOWLIST=mattermost.internal,*.svc.cluster.local,10.20.0.0/16
```
@tab Kubernetes
```yaml title="values.yaml"
webhooks:
  allowPrivateNetwork: true
  privateNetworkAllowlist: "mattermost.internal,10.20.0.0/16"
```
:::

Unter Docker Compose enthält `config.env` eine Zeile `ALLOW_PRIVATE_NETWORK_WEBHOOKS=false`: Ändern Sie diese, statt eine zweite hinzuzufügen, und führen Sie dann `npm run start` aus. Unter Kubernetes aktualisieren Sie das Release.

Einträge der Allowlist können durch Kommas, Leerzeichen oder Zeilenumbrüche getrennt sein, und jeder kann Folgendes sein:

- ein Hostname – `mattermost.internal`
- ein Platzhalter – `*.svc.cluster.local` (passt auf Subdomains, nicht auf das bloße Suffix)
- eine IPv4- oder IPv6-Adresse – `10.20.30.40`, `fd00::1`
- ein CIDR – `10.20.0.0/16`, `fd12:3456::/32`

Schema, Port, Pfad oder Benutzerangaben eines Eintrags werden entfernt; Sie können also einfach die Webhook-URL einfügen, die Sie schon haben. Ein Eintrag, der weder ein Hostname noch eine Adresse ist, etwa `10.0.0.256`, erlaubt nichts: Der Server nennt ihn beim Start in seinem Log.

Einem in der Allowlist genannten Hostnamen wird **ohne DNS-Prüfung** vertraut – genau darum nennen Sie ihn, denn er soll zu etwas aufgelöst werden, das die Sperrliste verweigern würde. Ein Adresseintrag wird mit dem Literal in der URL und mit jeder Adresse verglichen, die DNS dafür liefert.

> [!CAUTION]
> **Tragen Sie niemals `169.254.169.254` oder einen Bereich, der sie enthält, in die Allowlist ein.** Auf einer Cloud-VM gibt das jedem Projektmitglied die IAM-Zugangsdaten Ihrer Instanz.

## Andere ausgehende Verbindungen

Eine zweite Schutzschicht deckt ausgehende Verbindungen ab, deren Ziel ein Projektmitglied wählt, die aber keine Webhooks sind:

- externe Datenquellen (PostgreSQL-, MySQL-, SQL-Server-, ClickHouse-, Elasticsearch- und REST-API-Verbindungen), Verbindungen für Sicherheitsereignisse wie Splunk und Threat-Intel-Feeds
- LLM-Anbieter, einschließlich eines selbst gehosteten Ollama oder vLLM
- SMTP-Server – die SMTP-Einstellungen eines Projekts und die Workflow-Komponente **Email** – sowie OAuth-Token-URLs für SMTP und Workflows
- OIDC-Discovery für Single Sign-on
- die Überprüfung eigener Domains von Statusseiten und Dashboards
- HTTP-Schritte in Runbooks
- die URL der Grafana-OnCall-API, aus der ein Import liest (**Projekteinstellungen** > **Erweitert** > **Import aus anderem Tool**)

Diese Schutzschicht funktioniert umgekehrt zu den Webhook-Einstellungen. Bei einer selbst gehosteten Installation **erlaubt** sie die private Stufe standardmäßig, weil die Datenbank, der Mailserver oder der Modellserver, mit denen sich diese Verbindungen verbinden, meist in Ihrem eigenen Netzwerk liegen. Die verbotene Stufe – Loopback, Link-Local und der Cloud-Metadaten-Endpunkt – wird in jedem Fall verweigert, und dafür gibt es keine Allowlist.

`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` verschärft sie. Setzen Sie die Variable auf `true`, um die private Stufe auch für diese Verbindungen zu verweigern, etwa wenn die Projekte auf Ihrer Instanz Personen gehören, die Ihr internes Netzwerk nicht erreichen sollen:

:::tabs
@tab Docker Compose
```bash title="config.env"
DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true
```
@tab Kubernetes
```yaml title="values.yaml"
outboundConnections:
  blockPrivateNetwork: true
```
:::

Diese Einstellung gilt nicht für einen Globalen LLM-Anbieter, den ein Administrator statt eines Projekts konfiguriert (mit den Variablen `GLOBAL_LLM_PROVIDER_*`, dem Wert `vllm.globalProvider` des Helm-Charts oder im Admin-Dashboard unter **Einstellungen** > **Globale LLM-Anbieter**): Ein solcher Anbieter kann weiterhin private Adressen erreichen, wobei Loopback und Link-Local auch für ihn verweigert bleiben.

`true` schaltet sie ein, in beliebiger Groß- und Kleinschreibung; jeder andere Wert lässt sie aus, und OneUptime protokolliert eine Warnung, die ihn nennt. Auf einer Instanz mit `BILLING_ENABLED=true` ist sie immer an, egal was Sie setzen. Sie ändert nicht, welche Ziele die Webhook-Einstellungen oben oder die Sondeneinstellung unten erlauben; jedes Tor wird für sich konfiguriert. Sie ändert aber, wie Ablehnungen formuliert sind, auch für Webhooks und Workflow-Anfragen: Ist sie an, wird ein abgelehnter Hostname gemeldet, ohne zu sagen, wozu er aufgelöst wurde (siehe [Prüfen, ob es funktioniert](#prüfen-ob-es-funktioniert)).

Unter Docker Compose enthält `config.env` eine Zeile `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false` (fügen Sie sie hinzu, wenn Ihre `config.env` älter ist). Ändern Sie diese Zeile auf `true`, statt eine zweite hinzuzufügen, und führen Sie dann `npm run start` aus, damit die Container mit dem neuen Wert neu erstellt werden; `docker compose restart` liest `config.env` nicht neu ein. Unter Kubernetes setzen Sie den Wert in Ihrer Values-Datei und aktualisieren das Release; das Chart gibt ihn an die App- und Worker-Pods weiter.

Ist sie an, wird ein abgelehnter Hostname gemeldet, ohne zu sagen, wozu er aufgelöst wurde, zum Beispiel _"LLM provider host ollama.internal could not be reached."_ Ein Name, der gar nicht aufgelöst wird, erhält dieselbe Meldung, sodass Projektmitglieder mit diesen Feldern nicht herausfinden können, welche internen Namen es gibt. Eine als IP eingegebene Adresse wird weiterhin zusammen mit dem Grund genannt, zum Beispiel _"LLM provider host 10.0.4.12 is not allowed: private network address."_ Mit `LOG_LEVEL=DEBUG` protokolliert die App die Adresse, zu der jeder abgelehnte Name aufgelöst wurde.

Hinter einem ausgehenden Proxy gehen die Verbindungen über HTTP durch ihn, wie Webhooks: Datenquellen und Verbindungen für Sicherheitsereignisse, die über HTTP gelesen werden, Threat-Intel-Feeds, LLM-Anbieter, OAuth-Token-URLs, Single Sign-on mit OIDC, externe Kalender, MCP-Server, Backups, die Überprüfung eigener Domains, HTTP-Schritte in Runbooks und der Grafana-OnCall-Import nutzen den Proxy aus `HTTPS_PROXY`, `HTTP_PROXY` oder `ALL_PROXY`, ob er mit einer Adresse oder einem Hostnamen angegeben ist. Ein Benutzername oder Passwort mit einem Zeichen, das eine URL reserviert, etwa `@`, `:` oder `%`, wird prozentkodiert geschrieben, wie in `http://user:p%40ss@proxy.internal:3128` für das Passwort `p@ss`, und OneUptime meldet sich mit dem dekodierten Wert an. OneUptime prüft die Adresse trotzdem zuerst und folgt nie einer Weiterleitung, aber der Proxy löst den Namen auf und baut die Verbindung auf; sperren Sie daher Link-Local-Ziele auf dem Proxy selbst, vor allem `169.254.169.254`. Auch die eigenen Anfragen des Servers an die Dienste, mit denen er arbeitet, gehen durch den Proxy: E-Mails über Amazon SES, Mailgun, Postmark, Resend, SendGrid und Microsoft Graph, SMS und Anrufe über Twilio, Push-Benachrichtigungen an die mobile App und an Browser, die Anmeldung mit Google und mit Microsoft, Besprechungen in Zoom, Google Meet und Microsoft Teams, Google SecOps, die Cloud-Marktplätze und AWS STS für die eigene AWS-Rolle des Servers. Auch der Microsoft Teams-Bot geht durch den Proxy: wenn er die Schlüssel abruft, mit denen er jede Nachricht aus Teams prüft, wenn er seine Tokens von Microsoft holt und wenn er antwortet. Lehnt der Proxy eine Anfrage ab, sagt der Fehler das, mit der Antwort des Proxys (`407`, wenn er Benutzername und Passwort nicht angenommen hat), und nennt den Proxy nie. Ein Host in `NO_PROXY` wird direkt verbunden, unter der Adresse, die OneUptime geprüft hat, wo es eine prüft: Tragen Sie Ihre internen Hosts dort ein, mit Namen, mit einer Endung wie `.corp.example` oder mit einem Adressbereich wie `10.0.0.0/8`. Der eigene Client von Twilio las nur `HTTP_PROXY`: Ist das der einzige gesetzte Proxy, gehen SMS und Anrufe weiter durch ihn, und der Server protokolliert einmal, dass seine übrigen HTTPS-Anfragen direkt gehen. Der Instanzmetadatendienst von EC2 und die Agenten von ECS und EKS Pod Identity, die dem Server seine eigenen AWS-Zugangsdaten geben, antworten nur dieser Maschine und werden daher immer direkt gefragt. Datenbank- und SMTP-Verbindungen und Git-Server verbinden sich immer direkt, ohne Proxy.

## Hinter einem ausgehenden Proxy

Legen Sie den Proxy an einer Stelle fest:

:::tabs
@tab Docker Compose
```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```
@tab Kubernetes
```yaml title="values.yaml"
outboundProxy:
  httpsProxy: http://proxy.corp.example:3128
  httpProxy: http://proxy.corp.example:3128
  noProxy: .corp.example,10.0.0.0/8
```
:::

Unter Docker Compose übernehmen ihn die App und der globale Runner, ebenso der Worker, der kritische Worker und der Telemetry Writer des Scale-Overlays. Die Sonde nimmt `GLOBAL_PROBE_1_HTTPS_PROXY_URL` und die Einstellungen daneben, und der Docker-Daemon einen eigenen Proxy: siehe [Hinter einem ausgehenden Proxy](/docs/installation/docker-compose#hinter-einem-ausgehenden-proxy). Führen Sie `npm start` aus, nachdem Sie sie geändert haben. Unter Kubernetes setzt das Chart sie auf jedem Pod, der den Code von OneUptime ausführt, den globalen Runner und die Sonden eingeschlossen: siehe [Hinter einem ausgehenden Proxy](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-an-outbound-proxy) in der Referenz des Charts.

Die eigenen Dienste von OneUptime werden immer direkt erreicht, was `NO_PROXY` auch sagt, daher listen Sie sie dort nicht auf. Es sind die Hosts, die `SERVER_APP_HOSTNAME`, `SERVER_HOME_HOSTNAME`, `DATABASE_HOST`, `CLICKHOUSE_HOST`, `VALKEY_HOST` und `TELEMETRY_WRITER_URL` nennen, und jeder Kubernetes-Service: ein Name, der auf `.svc` endet, oder auf `.svc.cluster.local` (`.svc.` und die Domain Ihres Clusters, wenn er eine andere hat). Diese Maschine (`localhost`, `127.0.0.1` und `::1`) wird ebenfalls direkt erreicht, außer der Proxy läuft auf ihr. Tragen Sie Ihre anderen internen Hosts in `NO_PROXY` ein, etwa eine API, die ein Webhook oder ein HTTP-Schritt eines Runbooks aufruft.

Der Proxy selbst kann über TLS erreicht werden: Seine URL beginnt dann mit `https://`. Auch das Zertifikat eines solchen Proxys prüft OneUptime. **Selbstsignierte Zertifikate zulassen** und das **CA-Zertifikat** eines Schritts betreffen den Server, an den eine Anfrage geht, nie den Proxy. Hat Ihre eigene Zertifizierungsstelle das Zertifikat des Proxys signiert, lassen Sie OneUptime dieser Stelle vertrauen, wie es der nächste Abschnitt beschreibt.

Um zu sehen, was der Server verwendet, öffnen Sie das Support-Paket im Admin-Dashboard. Sein `outboundProxy` nennt den Proxy mit Host und Port, nie seinen Benutzernamen oder sein Passwort, und listet die Hosts auf, die direkt erreicht werden, was `NO_PROXY` auch sagt.

Um zu sehen, was durchkommt, öffnen Sie **Netzwerk & Domains** unter **OneUptime-Zustand** im Admin-Dashboard und wählen **Erneut ausführen**. Seine Karte **Ausgehend** verbindet sich mit jedem Dienst, den Ihre Einstellungen verwenden, so wie die eigenen Anfragen von OneUptime, und sagt für jeden, ob die Verbindung direkt oder über den Proxy ging und was sie aufgehalten hat: ein Name, der nicht aufgelöst wird, eine Firewall, die die Verbindung ablehnt oder verwirft, der Proxy, der den Tunnel verweigert (`407`, wenn er Benutzername und Passwort nicht angenommen hat), oder ein Zertifikat, das von einer Stelle signiert ist, der der Server nicht vertraut.

## Ihrer eigenen Zertifizierungsstelle vertrauen

OneUptime lehnt einen Server ab, dessen Zertifikat Ihre eigene Zertifizierungsstelle signiert hat, bis es dieser Stelle vertraut: einen internen Webhook, ein SMTP-Relay, einen SSO-Anbieter, eine Website, die eine Sonde überwacht, oder einen Proxy, der TLS untersucht. Geben Sie ihm das Zertifikat der Stelle im PEM-Format, mit einer einzigen Einstellung:

:::tabs
@tab Docker Compose
```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```
@tab Kubernetes
```yaml title="values.yaml"
ssl:
  trustedCaBundle:
    existingConfigMap: corp-ca
    key: ca.crt
```
:::

Unter Docker Compose liegt die Datei auf dem Server, und Docker Compose bindet sie in jeden Container ein, der den Code von OneUptime ausführt: siehe [Ihrer eigenen Zertifizierungsstelle vertrauen](/docs/installation/docker-compose#ihrer-eigenen-zertifizierungsstelle-vertrauen). Führen Sie `npm start` aus, nachdem Sie sie gesetzt haben. Unter Kubernetes bindet das Chart die ConfigMap, oder das Secret, das `existingSecret` nennt, in jeden Pod ein, der den Code von OneUptime ausführt, den globalen Runner und die Sonden eingeschlossen. `pem` nimmt stattdessen die Zertifikate selbst: siehe [Ihrer eigenen Zertifizierungsstelle vertrauen](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#trust-your-own-certificate-authority) in der Referenz des Charts. So oder so vertraut OneUptime Ihren Zertifizierungsstellen zusätzlich zu den öffentlichen, und ebenso die Browser synthetischer Monitore.

`NODE_EXTRA_CA_CERTS` in `config.env` erreicht keinen Container. Zertifikatsprüfungen auszuschalten, mit `NODE_TLS_REJECT_UNAUTHORIZED=0` oder dem `ssl.skipVerification` des Charts, lässt jeden im Netzwerk lesen und ändern, was OneUptime sendet. **OneUptime-Zustand** im Admin-Dashboard meldet das und nennt die Einstellung oben für Ihre Installation.

## Sonden und Monitore

Fünf Monitortypen sind betroffen: **API**, **Website**, **Externe Statusseite**, **Benutzerdefinierter JavaScript-Code** und **Synthetischer Monitor**. Auf einer Standard-Sonde können sie öffentliche HTTP(S)-Ziele erreichen, verweigern aber privaten Adressraum. Monitore vom Typ API, Website und Externe Statusseite validieren DNS-Ergebnisse für jede Verbindung, legen sie fest und prüfen jede Weiterleitung erneut; Benutzerdefinierter JavaScript-Code wendet dieselbe Adressrichtlinie in seiner Sandbox-Brücke an; der Browser eines synthetischen Monitors und die HTTP-Anfragen seines Skripts gehen alle über einen Proxy auf der Sonde hinaus, der sie auf jede Seite, jede Anfrage, jeden WebSocket und jede Weiterleitung anwendet und sich nur mit der Adresse verbindet, die er geprüft hat; eine Navigation, die er ablehnt, schlägt mit dem Grund als Fehler des Skripts fehl und wird im Protokoll des Laufs genannt.

Den Schalter liest der **Sondenprozess aus seiner eigenen Umgebung**, nicht aus der des API-Servers, und jede Sonde liest ihn: die mit Docker Compose mitgelieferten, die vom Helm-Chart bereitgestellten und jede [eigene Sonde](/docs/probe/custom-probe), die Sie selbst betreiben. Wer eine Sonde bereitstellt, kontrolliert ihre Umgebung und weiß, welches Netzwerk diese Sonde sehen kann – eine eigene Sonde ist meist eine andere Maschine, oft von einer anderen Person betrieben, und sie liest nie die Konfiguration des API-Servers.

:::tabs
@tab Docker Compose
`config.env` enthält bereits eine Zeile `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false`: Ändern Sie diese Zeile auf `true`, statt eine zweite hinzuzufügen, denn wenn eine Variable zweimal vorkommt, gewinnt die spätere Zeile. Führen Sie dann `npm run start` aus, was die Container mit dem neuen Wert neu erstellt; `docker compose restart` liest `config.env` nicht neu ein. Jede mitgelieferte Sonde liest diese eine Zeile, sie gilt also für `probe-1` und, wo Ihr Stack eine zweite Sonde betreibt, für `probe-2`.

```bash title="config.env"
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
```
@tab Kubernetes
Setzen Sie den Wert pro Sonde in Ihrer Values-Datei und aktualisieren Sie das Release. Jeder Eintrag unter `probes:` ist eine eigene Sonde; setzen Sie ihn also bei jeder, die private Adressen erreichen soll:

```yaml title="values.yaml"
probes:
  one:
    allowPrivateNetworkMonitors: true
```
:::

Auf einer eigenen Sonde setzen Sie `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` in der eigenen Umgebung dieser Sonde und starten sie neu. Der Wert muss genau `true` sein; alles andere, etwa `TRUE` oder `1`, lässt den Schalter aus, und die Sonde sagt das in einer Warnung beim Start, egal auf welchen Wert `LOG_LEVEL` gesetzt ist.

Die mitgelieferten Sonden sind **globale Sonden**: Sie registrieren sich mit dem `REGISTER_PROBE_KEY` der Instanz, und jedes Projekt auf der Instanz kann sie auswählen. Den Schalter für eine mitgelieferte Sonde einzuschalten, lässt daher Monitore aus **jedem Projekt auf der Instanz** über sie private Adressen erreichen. Das will eine Installation für ein einzelnes Team meist. Wo Projekte diese Reichweite nicht teilen sollen – getrennte Teams oder Kunden, die Sie hosten –, lassen Sie ihn auf den mitgelieferten Sonden aus und stellen stattdessen in jedem Netzwerk eine private (eigene) Sonde bereit, die nur dort eingeschaltet ist.

Es gibt eine Ausnahme. Eine Sonde, die sich mit `REGISTER_PROBE_KEY` registriert und `BILLING_ENABLED=true` in ihrer eigenen Umgebung hat – eine globale Sonde des gehosteten Produkts mit offener Registrierung, bei dem sich jeder anmelden kann und alle Projekte die globalen Sonden teilen –, bleibt auch mit eingeschaltetem Schalter rein öffentlich und protokolliert beim Start eine Warnung, dass sie ihn nicht berücksichtigt. Die mit Docker Compose und dem Helm-Chart mitgelieferten Sonden erhalten das `BILLING_ENABLED` der Instanz automatisch; geben Sie es jeder anderen `REGISTER_PROBE_KEY`-Sonde, die Sie für eine solche Instanz betreiben. Auf andere Weise kann eine Sonde nicht erkennen, dass sie global ist; eine im Admin-Dashboard angelegte und mit `PROBE_ID` und `PROBE_KEY` betriebene globale Sonde beachtet den Schalter daher wie eine private: Schalten Sie ihn dort nicht ein, wenn Projekte das Netzwerk dieser Sonde nicht teilen sollen. Eine private Sonde beachtet den Schalter auf jeder Instanz.

Jede Sonde protokolliert beim Start ihre wirksame Richtlinie für private Netzwerke: ob die Überwachung privater Netzwerke an oder aus ist, und warum. Ein Wert, der nicht berücksichtigt wird, und eine globale Sonde, die der Schalter für jedes Projekt öffnet, werden auf jedem `LOG_LEVEL` als Warnungen protokolliert. Die normale Zeile „an“ oder „aus“ und das JSON `Settings of this probe`, das dieselbe Entscheidung unter `allowPrivateNetworkMonitors` festhält, werden bei `LOG_LEVEL=INFO` protokolliert, dem Standard von Docker Compose und des Helm-Charts. Eine Docker-Compose-Installation, die vor diesem Standard eingerichtet wurde, läuft womöglich noch mit `LOG_LEVEL=ERROR`, das sie nicht ausgibt: Setzen Sie dort `LOG_LEVEL=INFO`, um sie zu sehen. Prüfen Sie zuerst dieses Log, wenn ein Monitor auf einer gerade geänderten Sonde weiterhin abgelehnt wird.

Das Einschalten öffnet Loopback, Link-Local und den Cloud-Metadaten-Endpunkt **nicht**. Diese bleiben auf jeder Sonde verweigert, was vor allem für Sonden zählt, die in einem Netzwerk laufen, das dem Autor des Monitors nicht gehört.

> [!WARNING]
> Lassen Sie es auf Sonden aus, die Sie im Auftrag anderer Personen betreiben.

Hinter einem ausgehenden Proxy (`HTTPS_PROXY_URL`, `HTTP_PROXY_URL`) sendet eine Sonde die HTTP-Anfragen ihrer Monitore über ihn, außer an die Hosts, die ihr `NO_PROXY` nennt, und ein Proxy außerhalb Ihres Netzwerks erreicht eine private Adresse meist nicht. Führen Sie diese Hosts im `NO_PROXY` der Sonde so auf, wie Sie sie für den Server aufführen: nach Namen, nach einem Suffix wie `.corp.example` oder nach einem Adressbereich wie `10.0.0.0/8`. Ein Bereich trifft auf einen Monitor zu, dessen URL eine Adresse darin enthält, nicht auf einen Hostnamen, der in ihn aufgelöst wird. Jeder Monitor auf der Sonde liest die Liste auf dieselbe Weise: siehe [Über einen Proxy verbinden](/docs/probe/custom-probe#über-einen-proxy-verbinden). Die Anfragen von Custom-Code-Monitoren gehen direkt hinaus, ohne den Proxy.

## Prüfen, ob es funktioniert

Führen Sie den Workflow oder Monitor erneut aus. Wird er weiterhin abgelehnt, nennt die Fehlermeldung, welches Tor geschlossen ist:

- _"...points to a private network address and is not allowed. Self-hosted instances can allow this by setting `ALLOW_PRIVATE_NETWORK_WEBHOOKS`..."_ – die Einstellung des API-Servers fehlt.
- _"...is not allowed. This subscriber signed up on the status page, so its webhook must be on the public internet."_ oder _"...is not allowed. Use a webhook URL on the public internet."_ auf der Statusseite selbst – der Webhook gehört einem Abonnenten, der sich auf der Statusseite eingetragen hat, und dafür gibt es keine Einstellung. Lassen Sie ihn stattdessen von Ihrem Team als Webhook-Abonnenten hinzufügen, im Dashboard, mit einem API-Schlüssel oder per Workflow.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it."_ – eine private (eigene) Sonde hat den Monitor ausgeführt, und ihr Schalter ist aus. Beachten Sie, dass er auf der Sonde gesetzt wird, nicht auf dem API-Server.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it (probes.<name>.allowPrivateNetworkMonitors in the Helm chart). This is a global probe, so that allows it for every project on this instance; otherwise, select a private probe deployed on that network."_ – eine mitgelieferte (globale) Sonde hat den Monitor ausgeführt, und ihr Schalter ist aus. Schalten Sie ihn wie oben beschrieben für diese Sonde ein, wenn jedes Projekt auf der Instanz dieses Netzwerk erreichen darf; andernfalls wählen Sie für den Monitor eine private Sonde.
- _"...Global probes cannot monitor private network addresses. Deploy and select a private probe for this target."_ – eine globale Sonde mit `BILLING_ENABLED=true` in ihrer Umgebung hat den Monitor ausgeführt. Automatisch registrierte globale Sonden bleiben dort rein öffentlich, egal was ihr Schalter sagt; stellen Sie eine private Sonde im Netzwerk des Ziels bereit und wählen Sie sie für den Monitor.
- _"Monitor target host ... could not be reached."_ – ein Monitor vom Typ API, Website, Externe Statusseite oder Synthetischer Monitor, dessen Ziel ein **Hostname** ist, meldet dies sowohl, wenn der Name zu einer abgelehnten Adresse aufgelöst wird, als auch, wenn DNS fehlschlägt, sodass sich mit einem Monitor nicht ermitteln lässt, welche internen Namen es gibt. Die zugehörigen Fehlerdetails nennen in beiden Fällen `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`; sie sagen nicht, welcher Fall vorlag. Zeigt der Name auf eine private Adresse, prüfen Sie im Start-Log der Sonde deren Richtlinie für private Netzwerke; ist sie aus, ist die Lösung dieselbe wie bei den Meldungen oben. Mit `LOG_LEVEL=DEBUG` protokolliert die Sonde außerdem den genauen Grund für jeden abgelehnten Namen.
- _"Request URL could not be reached."_ – dieselbe Regel für einen Monitor vom Typ **Benutzerdefinierter JavaScript-Code**: Ein Skript, das einen **Hostnamen** anfragt, erhält dies sowohl, wenn der Name zu einer abgelehnten Adresse aufgelöst wird, als auch, wenn DNS fehlschlägt. Mit `LOG_LEVEL=DEBUG` protokolliert die Sonde den genauen Grund.
- _"Webhook URL could not be reached."_ oder, aus einem Workflow, _"Request URL could not be reached."_ – die Instanz läuft mit `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true` (oder `BILLING_ENABLED=true`), sodass ein abgelehnter **Hostname** nicht erklärt wird: Er wurde entweder zu einer abgelehnten Adresse aufgelöst oder gar nicht. Mit `LOG_LEVEL=DEBUG` protokolliert die App oder der Worker, welcher Fall es war, und die Adresse.
- _"...points to a private, loopback, or link-local address and is not allowed."_ – das Ziel liegt in der verbotenen Stufe. Für einen Webhook nennen Sie den genauen Host oder CIDR in `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`, wenn Sie ihn wirklich brauchen. Für einen Monitor gibt es keine Ausnahme.
- _"...hostname could not be resolved via DNS."_ – der Container kann den Namen nicht auflösen. Prüfen Sie, ob er ein Netzwerk mit dem Ziel teilt.

## Sicherheitshinweise

Dies zu öffnen ändert tatsächlich, was Ihre OneUptime-Instanz erreichen kann; es lohnt sich also, bewusst vorzugehen:

- **Bevorzugen Sie die Allowlist gegenüber dem pauschalen Schalter.** `mattermost.internal` zu nennen ist eine viel kleinere Freigabe, als jede RFC-1918-Adresse zu öffnen.
- **Wer einen Workflow oder einen Monitor vom Typ API, Website, Externe Statusseite, Benutzerdefinierter JavaScript-Code oder Synthetischer Monitor erstellen oder einer Statusseite einen Abonnenten hinzufügen kann, erreicht alles, was Sie erlaubt haben.** Behandeln Sie die Mitgliedschaft in diesen Projekten entsprechend.
- **Der Antworttext kommt zurück.** Eine API-Komponente in einem Workflow gibt Status, Header und Body in das Workflow-Log zurück; ein erlaubter Host ist also lesbar, nicht nur beschreibbar.
- **Weiterleitungen werden bei Webhook-Anfragen nie befolgt**, sodass ein erlaubter öffentlicher Host den Server nicht mit einem zweiten Sprung auf einen internen weiterleiten kann.
- **OneUptime verbindet sich mit der Adresse, die es geprüft hat.** Der Hostname eines Webhooks wird einmal aufgelöst, wenn seine URL geprüft wird, und die Anfrage geht an eine Adresse, die diese Auflösung freigegeben hat; ein Name, der einen Moment später anders antwortet (DNS-Rebinding), bekommt die Verbindung also nie. TLS prüft das Zertifikat weiterhin gegen den Namen in der URL.
- **Über einen ausgehenden Proxy verbindet sich der Proxy.** Sendet der API-Server über einen Proxy aus `HTTPS_PROXY`, `HTTP_PROXY` oder `ALL_PROXY` (außer für die Hosts in `NO_PROXY`), gehen Webhooks weiterhin über ihn: OneUptime prüft die Adresse trotzdem zuerst und folgt nie einer Weiterleitung, aber der Proxy löst den Namen auf und baut die Verbindung auf. Sperren Sie private und Link-Local-Ziele auf dem Proxy selbst, vor allem `169.254.169.254`.
- **Begrenzen Sie wo möglich pro Sonde statt instanzweit.** Eine in einem Netzwerk bereitgestellte Sonde ist eine engere Freigabe, als den ausgehenden Verkehr des API-Servers zu öffnen.

## Nächste Schritte

:::cards
- [Eigene Sonden](/docs/probe/custom-probe): Eine Sonde in dem Netzwerk betreiben, das sie prüfen soll.
- [Workflow-Konfiguration](/docs/workflows/configuration): Was Workflow-Schritte erreichen und tun können.
- [LLM-Anbieter](/docs/ai/llm-provider): OneUptime AI mit einem Modell in Ihrem Netzwerk verbinden.
- [Architektur](/docs/self-hosted/architecture): Welcher Teil einer selbst gehosteten Installation welche Verbindung herstellt.
- [Hinter einem VPN oder einer Firewall](/docs/self-hosted/behind-a-firewall): Der umgekehrte Weg: Was Ihren Server von außen erreicht.
:::

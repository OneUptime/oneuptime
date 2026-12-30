# Architektur

Eine selbst gehostete OneUptime-Installation besteht aus einer Handvoll Container: einem Ingress, über den jede Anfrage hereinkommt, einem App-Image, das die Arbeit erledigt, Sonden, die die Prüfungen Ihrer Monitore ausführen, und den Datenspeichern. Diese Seite zeigt, wie sie zusammenspielen, was jeder Teil tut und welche Verbindungen Ihr Netzwerk überqueren.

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
            Postgres[("PostgreSQL<br/>Konfiguration,<br/>Zustand und<br/>Warteschlangen")]
            ClickHouse[("ClickHouse<br/>Logs, Metriken,<br/>Traces")]
            Valkey[("Valkey<br/>(optional)<br/>Cache, Zähler<br/>und Sperren")]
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
- Die **App** hält ihren Zustand und die Warteschlangen ihrer Hintergrundjobs in PostgreSQL und die Telemetrie in ClickHouse. Ihr Cache, ihre Zähler und ihre Sperren liegen in Valkey (dem BSD-lizenzierten Fork von Redis 7.2), wo eines läuft, das dann auch die Live-Updates überträgt. Das Helm-Chart betreibt eines. Docker Compose tut es nur, wenn Sie es einschalten, und sonst hält die App sie selbst.
- **Sonden** können in Ihrem Cluster laufen (empfohlen) und/oder an anderer Stelle in Ihrem Netzwerk. Sie können Folgendes überwachen:
  - Interne/private Dienste hinter Ihrer Firewall.
  - Externe/öffentliche Ressourcen im Internet.
- Sondenergebnisse werden an die App gesendet, in PostgreSQL eingereiht und von den Hintergrundjobs in Ihre Datenspeicher geschrieben. Eine Sonde an anderer Stelle in Ihrem Netzwerk erreicht die App über den Ingress, unter Ihrer OneUptime-URL.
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
| Browser-Runner | `browser-runner` | `browserRunner` jeder Sonde unter `probes` | Die Browser, in denen eine Sonde ihre synthetischen Monitore ausführt, neben der Sonde. Nur diese Sonde erreicht ihn. |
| Globaler Runner | `global-runner` | `globalRunner` | Ein [globaler Runner](/docs/runbooks/agents#globale-runner): Er führt die JavaScript-Schritte jedes Projekts aus, das keinen eigenen Runner wählt, jeden in einer Sandbox, die nur das Internet erreicht, und die Codekorrekturen von OneUptime AI in jedem Code-Repository, das keinen wählt. Er hat seinen eigenen Schlüssel und sonst nichts vom Server. Bash-, SSH- und kubectl-Schritte laufen auf [Runnern](/docs/runbooks/agents), die Sie dort installieren, wo sie laufen sollen. |
| PostgreSQL | `postgres` | `postgresql` oder `postgresOperator.cnpg` | Projekte, Monitore, Incidents, Benutzer und alle anderen Einstellungen und Zustände. Die Warteschlangen der Hintergrundjobs. |
| ClickHouse | `clickhouse` | `clickhouse` oder `clickhouseOperator.altinity` | Logs, Metriken, Traces, Ausnahmen, Profile und Monitor-Logs. |
| Valkey | `valkey` | `valkey`, standardmäßig aus | Der Cache, Zähler, Sperren und kurzlebiger Zustand wie ausstehende Push-Belege, wo eines läuft. Mehr als eine Replik der App braucht es. |
| ClamAV | `clamav` | `clamav` (standardmäßig aus) | Prüft die Dateien, die Personen senden, auf Malware, bevor sie gespeichert werden. Läuft nur, wenn Sie es einschalten: `COMPOSE_PROFILES=clamav` mit Docker Compose, `clamav.enabled` mit Helm. |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway` (standardmäßig aus) | Führt die Telefonanrufe von OneUptime über Ihre eigene SIP-Telefonanlage, mit auf dem Server erzeugter Sprache, für eine Installation, die keinen Telefonieanbieter erreichen kann (siehe [Air-Gapped SMS und Anrufe](/docs/self-hosted/air-gapped-sms-and-calls)). Läuft nur, wenn Sie es einschalten: `COMPOSE_PROFILES=sip-voice-gateway` mit Docker Compose, `sipVoiceGateway.enabled` mit Helm. |

Alle Rollen der App sind dasselbe Image: Docker Compose führt sie in einem `app`-Container aus, und das Helm-Chart kann den Worker und den Telemetrie-Writer als eigene Deployments ausführen. Wie Sie jede Stufe dimensionieren, steht unter [Dimensionierung und Kapazitätsplanung](/docs/installation/sizing).

## Die Hintergrundjobs

Das meiste, was OneUptime von sich aus tut, läuft als Hintergrundjobs über Warteschlangen in PostgreSQL: Bereitschaftsalarmierungen und Eskalationen, Heartbeat-Prüfungen, Abonnentenbenachrichtigungen, Sondenergebnisse, Workflows, Runbooks und die Warnungen, die OneUptime seinen Master-Admins über sich selbst sendet.

Ein Server arbeitet die Warteschlangen ab, sofern er nicht mit `DISABLE_QUEUE_WORKERS=true` läuft:

- **Docker Compose:** Der `app`-Container arbeitet sie ab. Mit dem Profil `worker` aus `docker-compose.scale.yml` setzen Sie `DISABLE_QUEUE_WORKERS=true`, und stattdessen arbeiten die `worker`-Container sie ab.
- **Kubernetes:** Die `app`-Pods arbeiten sie ab. Mit `worker.enabled` setzt das Chart `DISABLE_QUEUE_WORKERS=true` an den `app`-Pods, und stattdessen arbeiten die `<release>-worker`-Pods sie ab.

`WORKER_QUEUES` nennt die Warteschlangen, aus denen ein Server Jobs übernimmt, damit die Jobs, die Personen alarmieren, getrennt von der Masse der Telemetrie laufen. Ab dem mittleren Skalierungsprofil betreibt das Chart `<release>-critical-worker`-Pods, die Bereitschaftsalarmierungen und Eskalationen, die Ergebnisse der Sonden, die Auswertungen der Telemetrie-Monitore und die Folgeschritte neuer Vorfälle allein übernehmen (`WORKER_QUEUES=critical`), und die `app`- und `worker`-Pods überlassen ihnen diese Warteschlangen (`WORKER_QUEUES=-critical`): Eine Flut von Telemetrie kann die Alarmierung dann nicht verlangsamen. Unter Docker Compose tut das Profil `critical-worker` aus `docker-compose.scale.yml` dasselbe.

In der Enterprise Edition zeigt **Admin Dashboard > OneUptime-Zustand > Hintergrund-Warteschlangen**, wie viele Worker die Jobs jeder Warteschlange übernehmen und welches Release jeder ausführt.

### Wenn kein Server die Warteschlangen abarbeitet

Übernimmt kein Server Jobs aus einer Warteschlange, warten ihre Jobs, und keiner läuft, doch die Warteschlange wirkt ruhig: Von jedem geplanten Job wartet dort nur eine Ausführung, die nächste, also zählt kaum etwas als wartend. Der obere Bereich von **OneUptime-Zustand**, `npm run doctor` und `HelmChart/Public/diagnose.sh` nennen solche Warteschlangen, als etwas zu beheben, wenn Bereitschaftsalarmierungen oder Benachrichtigungen darunter sind. Sie melden auch, wenn die geplanten Jobs einer Warteschlange mehr als fünf Minuten zu spät sind, obwohl ein Worker verbunden ist, und wenn die eigenen Prüfungen von OneUptime, die den Master-Admins ihre Warnungen und Kapazitäts-E-Mails senden, seit 15 Minuten nicht gelaufen sind.

So arbeitet wieder ein Server die Warteschlangen ab:

- **Docker Compose:** Setzen Sie `DISABLE_QUEUE_WORKERS=false` in `config.env`, damit der `app`-Container sie abarbeitet. Oder behalten Sie die `worker`-Container: Tragen Sie `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` und `COMPOSE_PROFILES=worker` in `config.env` ein, damit `npm start` und `npm run update` sie behalten. Führen Sie dann `npm start` aus. Laufen die `worker`-Container, lesen Sie ihr Log mit `npm run logs -- worker`.
- **Kubernetes:** Sehen Sie nach, warum die Worker-Pods keine Jobs übernehmen:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Pods, die immer wieder neu starten, fehlt oft Arbeitsspeicher: Erhöhen Sie `worker.resources` und führen Sie dann `helm upgrade` aus.

Sind es die Warteschlangen, die `WORKER_QUEUES=-critical` den kritischen Workern überlässt (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` und `RecordCreatedFollowUp`), nennt die Abhilfe stattdessen die kritischen Worker. Prüfen Sie unter Docker Compose, dass `COMPOSE_PROFILES` den Eintrag `critical-worker` enthält, führen Sie `npm start` aus und lesen Sie ihr Log mit `npm run logs -- critical-worker`: Die Jobs dieser Warteschlangen sagen dort, warum sie fehlschlagen. Sehen Sie unter Kubernetes auf dieselbe Weise nach, warum die `<release>-critical-worker`-Pods keine Jobs übernehmen, und in ihrem Log, warum die Jobs dieser Warteschlangen fehlschlagen; erhöhen Sie `criticalWorker.resources` für Pods, die immer wieder neu starten. Fallen die kritischen Worker zurück, nennt OneUptime-Zustand `CRITICAL_WORKER_REPLICAS` unter Docker Compose und `criticalWorker.keda.maxReplicas` oder `criticalWorker.replicaCount` unter Kubernetes.

OneUptime zählt die Worker in PostgreSQL, wo jeder von ihnen alle 30 Sekunden meldet, dass er Jobs einer Warteschlange übernimmt. Lässt sich das nicht lesen, sagt OneUptime das, statt die Warteschlangen für gesund zu erklären: Der obere Bereich von **OneUptime-Zustand**, `npm run doctor` und `HelmChart/Public/diagnose.sh` nennen **Warteschlangen-Worker** als Prüfung, die nicht laufen konnte, und die Seite Hintergrund-Warteschlangen zeigt ihre Worker als unbekannt.

### Wenn ein geplanter Job stehen bleibt oder immer wieder fehlschlägt

OneUptime führt auf diesen Warteschlangen rund 240 geplante Jobs aus: Bereitschaftseskalationen, Heartbeat-Prüfungen, Aufbewahrung, Zertifikatserneuerung und, in der Enterprise Edition, Backups. Jede Ausführung hält in PostgreSQL fest, wann sie begann, wie lange sie dauerte und wie sie endete, ob Sie die eigene Telemetrie von OneUptime irgendwohin senden oder nicht. **Admin Dashboard > OneUptime-Zustand > Geplante Jobs** führt in jeder Edition jeden Job auf, mit seinem Zeitplan, seiner letzten Ausführung, wie diese endete und wie viele Ausführungen nacheinander fehlschlugen.

Der obere Bereich von **OneUptime-Zustand**, `npm run doctor` und `HelmChart/Public/diagnose.sh` nennen:

- einen Job, der drei seiner Intervalle lang nicht gestartet ist: Seine nächste Ausführung wurde möglicherweise nicht eingereiht. Ein Job auf einer Warteschlange, die kein Server abarbeitet, bleibt dem Befund dieser Warteschlange überlassen, siehe oben.
- einen Job, dessen letzte drei Ausführungen fehlschlugen oder ihre Zeit überschritten, mit seinem letzten Fehler. Eine fehlgeschlagene Ausführung wird nicht wiederholt: Die nächste geplante Ausführung des Jobs ist der neue Versuch.
- einen Job, dessen letzte drei Ausführungen übersprungen wurden, weil seine vorherige Ausführung noch lief: Eine Ausführung dauert länger, als der Zeitplan des Jobs erlaubt, daher läuft der Job seltener, als sein Zeitplan vorsieht.

Ein Job, der nicht gestartet ist oder immer wieder fehlschlägt, ist etwas zu beheben, wenn er ein Bereitschafts-, Eskalations- oder Heartbeat-Job ist, und sonst einen Blick wert. Ein übersprungener Job ist einen Blick wert. Für einen Job, den sein Dispatcher nur ausführt, wenn es Arbeit gibt, etwa einen Job, der Inhaber benachrichtigt, wird nie gemeldet, dass er nicht läuft: Gemeldet wird dann sein Dispatcher. Bei einer neuen Installation wird ein Job ohne aufgezeichnete Ausführung erst genannt, wenn drei seiner Intervalle vergangen sind.

Ein stehen gebliebener Job läuft wieder, sobald seine nächste Ausführung eingereiht ist: Jeder Server, der die Warteschlangen abarbeitet, reiht beim Start die nächste Ausführung jedes Jobs ein und eine verschwundene binnen Sekunden nach ihrem Zeitpunkt erneut. Jede Ausführung, die er nicht einreihen konnte, protokolliert er als Fehler, mit `Could not queue the run of`. Um zu sehen, warum ein Job fehlschlägt, suchen Sie im Log dieser Server nach dem Namen des Jobs:

- **Docker Compose:** `npm run logs -- app` oder `npm run logs -- worker`, wenn die `worker`-Container die Warteschlangen abarbeiten.
- **Kubernetes:** `kubectl logs deploy/<release>-app` oder `kubectl logs deploy/<release>-worker`, wenn `worker.enabled` gesetzt ist.

### Wenn Hintergrundjobs immer wieder fehlschlagen

Jeder Hintergrundjob, der nach seinem letzten Versuch endgültig fehlschlägt, wird in PostgreSQL nach seiner Warteschlange aufbewahrt, mit seinen Daten, seinem letzten Fehler und den letzten Zeilen, die er protokolliert hat, beides ohne Geheimnisse. Eine Warteschlange behält ihre letzten 100 fehlgeschlagenen Jobs, `MonitorIngest` und `TelemetryMonitorEvaluation` ihre letzten 50 und das Audit-Protokoll mehr, wie weiter unten beschrieben. Eine Ausführung, die an ihrem Zeitlimit stoppt und innerhalb ihrer Karenzzeit zurückkehrt, ist kein Fehlschlag.

**Admin Dashboard > OneUptime-Zustand > Hintergrund-Warteschlangen** führt in jeder Edition die Hintergrundjobs auf, die in der letzten Stunde fehlschlugen: wie oft jeder in den letzten 15 Minuten und in der Stunde fehlschlug, wann er zum ersten und zum letzten Mal fehlschlug und warum er zuletzt fehlschlug. Gezählt werden nur die fehlgeschlagenen Jobs, die die Warteschlange behält. Sind in den letzten 15 Minuten 10 oder mehr Jobs einer Warteschlange fehlgeschlagen, nennen der obere Bereich von **OneUptime-Zustand**, `npm run doctor` und `HelmChart/Public/diagnose.sh` diese Warteschlange, den zuletzt fehlgeschlagenen Job und seinen Fehler, als einen Blick wert. In der Enterprise Edition zeigt **Admin Dashboard > OneUptime-Zustand > Hintergrund-Warteschlangen** diese Warteschlange als fehlerhaft und eine Warteschlange mit weniger Fehlschlägen in der letzten Stunde mit deren Anzahl. Die fehlgeschlagenen Jobs, die eine Warteschlange behält, färben sie, wie alt sie auch sind, nicht mehr rot.

Um zu sehen, warum die Jobs fehlschlagen, lesen Sie den Fehler, den die Liste zeigt, und dann das Log der Server, die die Warteschlangen abarbeiten, mit den Befehlen oben: Jeder Fehlschlag wird als `Queue job failed` protokolliert, mit dem Namen des Jobs. Beheben Sie, was der Fehler nennt; oft ist es ein Mailserver, ein Webhook oder ein anderer Dienst, der OneUptime abweist. Sobald die Jobs nicht mehr fehlschlagen, sinken die Zahlen im Lauf der Stunde.

Sobald Sie es behoben haben, führen Sie die fehlgeschlagenen Jobs erneut aus. Jeder Job in der Liste hat **Wiederholen**, das jeden seiner fehlgeschlagenen Jobs noch einmal ausführt, und **Verwerfen**, das sie nach Ihrer Bestätigung mit ihren Daten entfernt. Beide wirken auf jeden seiner fehlgeschlagenen Jobs, den die Warteschlange behält, wie alt er auch ist. In der Enterprise Edition zeigt **Fehler anzeigen** neben einer Warteschlange unter **Hintergrund-Warteschlangen** ihre fehlgeschlagenen Jobs, mit **Alle wiederholen** und **Alle verwerfen**. Nur ein Master-Admin kann sie verwenden, und **Admin Dashboard > OneUptime-Zustand > Zustandsprotokoll** zeichnet jede Verwendung auf: wer, welche Warteschlange und welcher Job und wie viele Jobs. Das Warteschlangen-Dashboard (`ENABLE_QUEUE_DASHBOARD`) brauchen Sie dafür nicht mehr.

### Wenn Einträge des Audit-Protokolls nicht gespeichert werden konnten

Ein Worker speichert jeden Eintrag des Audit-Protokolls in ClickHouse. Weist ClickHouse die Einfügung ab, wird der Job, der den Eintrag enthält, etwa einen Tag lang erneut versucht. Ein Job, der dann noch fehlschlägt, wird bei den fehlgeschlagenen Jobs des Audit-Protokolls behalten, den neuesten 10.000, wie alt sie auch sind: Neustarts, Deployments und neue Worker entfernen sie nicht mehr. Seine Einträge werden nirgendwo sonst gespeichert.

Solange das Audit-Protokoll welche behält, sagen das der obere Bereich von **OneUptime-Zustand** und `npm run doctor`, mit der Mindestzahl der Einträge: Jeder Job enthält einen Eintrag oder mehr. Sobald ClickHouse wieder Einfügungen annimmt, etwa sobald sein Datenträger wieder Platz hat, wählen Sie **Wiederholen** unter diesem Befund auf der ersten Seite von **OneUptime-Zustand**. Jeder Job wird noch einmal ausgeführt, und seine Einträge erscheinen im Audit-Protokoll, sobald ein Worker sie speichert, mit dem Zeitpunkt ihrer Speicherung. In der Enterprise Edition tut das auch **Alle wiederholen** bei den Fehlern der Warteschlange `AuditLogWrite` unter **Hintergrund-Warteschlangen**. **Verwerfen** entfernt die Einträge endgültig. Nur ein Master-Admin kann beides tun, und **Admin Dashboard > OneUptime-Zustand > Zustandsprotokoll** zeichnet jede Verwendung auf.

### Wenn ein Prozess immer wieder neu startet

Jeder Serverprozess von OneUptime (die App und, wo sie getrennt laufen, der Worker, der Ingest und der Telemetrie-Writer) meldet Valkey alle 10 Sekunden seine Version, seinen Arbeitsspeicher und wie lange seine Event-Loop blockiert war. **Admin Dashboard > OneUptime-Zustand > Prozesse** führt sie in jeder Edition auf, mit dem Ende jedes Laufs der letzten 24 Stunden: gestoppt, ohne sauberes Herunterfahren beendet, abgestürzt oder Start fehlgeschlagen, mit der ersten Zeile seines Fehlers. Ein fehlgeschlagener Start bleibt einen Tag lang aufgeführt, sodass Sie den Grund auch dann noch lesen können, wenn Sie ihn behoben haben.

Der obere Bereich von **OneUptime-Zustand**, `npm run doctor` und `HelmChart/Public/diagnose.sh` melden, wenn:

- ein Container oder Pod binnen einer Stunde 3-mal oder öfter neu gestartet ist, nach Läufen, die ohne sauberes Herunterfahren endeten, abstürzten oder nicht starten konnten. Ab 10-mal ist es etwas zu beheben. Ein Rolling Upgrade, ein Scale-out und `docker compose restart` zählen nicht: Sie stoppen jeden Prozess sauber oder starten neue Pods;
- ein Prozess in jedem seiner letzten drei Berichte mehr als 90 % des Speicherlimits seines Containers belegt hat oder, aus einer älteren Version, die mit Node.js läuft, mehr als 90 % seines Heaps;
- die Event-Loop eines Prozesses in jedem seiner letzten drei Berichte eine Sekunde oder länger blockiert war;
- sich eine Weile kein Prozess einer Rolle gemeldet hat und die letzten nicht sauber beendet wurden.

Ein Lauf, der ohne sauberes Herunterfahren endete, wurde zwangsweise beendet: meist, weil ihm der Arbeitsspeicher ausging, manchmal wegen eines fehlgeschlagenen Health-Checks oder eines verlorenen Knotens. Belegte er zuletzt 90 % oder mehr seines Arbeitsspeichers, sagt OneUptime, dass ihm der Speicher vermutlich ausging. So geben Sie einem Prozess mehr Arbeitsspeicher:

- **Docker Compose:** Die Container von OneUptime haben kein Speicherlimit, geben Sie also dem Server mehr Arbeitsspeicher. Auf einem kleinen Server schalten Sie stattdessen das Low-RAM-Profil ein: Setzen Sie `ONEUPTIME_COMPOSE_OVERLAY=low-ram` und `SERVER_PRODUCTS=monitoring-and-status-pages` in `config.env` und führen Sie dann `npm start` aus. Mit diesem Profil hat jeder Container ein Speicherlimit: Um das der App zu erhöhen, setzen Sie `mem_limit` unter `app` in `docker-compose.override.yml` und führen Sie dann `npm start` aus. Was ein Container vor dem Stoppen protokolliert hat, lesen Sie mit `docker compose logs app`.
- **Kubernetes:** Erhöhen Sie `app.resources.limits.memory` in Ihren Helm-Werten (für diese Pods dasselbe unter `worker`, `telemetryWriter` oder `ingest`) und führen Sie dann `helm upgrade` aus. Was ein Pod vor seinem letzten Neustart protokolliert hat, lesen Sie mit `kubectl logs --previous <pod>`.

Ist Valkey ausgefallen, kann die Seite die Prozesse nicht aufführen, und OneUptime-Zustand führt sie unter den Prüfungen auf, die nicht laufen konnten.

### Wenn Teile von OneUptime mit verschiedenen Releases oder Einstellungen laufen

Nach einem Upgrade läuft ein Teil von OneUptime, der ihm nicht gefolgt ist, weiter mit dem alten Release: ein neuer Pod, der sein Image nicht ziehen kann, sodass der alte weiter bedient, ein Worker, der auf einen älteren Tag festgelegt ist, ein Container, der nicht neu erstellt wurde, eine globale Sonde oder ein Runner, die Sie selbst gestartet haben. **Admin Dashboard > OneUptime-Zustand > Versionen** führt in jeder Edition das Release, den Build und die Edition dieses Servers auf, jeden Serverprozess, jede globale Sonde und ihre Replikate, jeden globalen Runner und die Version, die PostgreSQL, ClickHouse und Valkey jeweils melden. Ein Teil auf einem anderen Release als der Server ist markiert, mit der Angabe, wie Sie ihn aktualisieren.

**Admin Dashboard > OneUptime-Zustand > Globale Sonden** listet die globalen Sonden und globalen Runner zusammen auf, in jeder Edition: ob jeder verbunden ist, sein Release im Vergleich zu dem des Servers und wann er zuletzt gesehen wurde. Die Zeile einer globalen Sonde sagt außerdem, wann sie im Rückstand ist, wie viele ihrer Replikate berichten, wie viele davon in Schwierigkeiten sind, wie ausgelastet sie sind, wie viele Ergebnisse sie verworfen haben und welcher Autoscaler sie betreibt. Die Befunde von „OneUptime-Zustand“, die eine Sonde oder einen Runner nennen, stehen in ihrer Zeile, und jeder öffnet die Übersicht, wo seine Behebung steht. Solange Runbooks und Code beide abgeschaltet sind, läuft keine Arbeit auf einem Runner, daher wird keiner aufgeführt.

**Admin Dashboard > OneUptime-Zustand > Globale Sonden** listet in jeder Edition unter **Sondenreplikate** jedes Replikat jeder verbundenen Sonde auf, das in den letzten 5 Minuten berichtet hat, mit dem, was es berichtet hat: sein Release, wann es zuletzt berichtet hat, was mit ihm nicht stimmt und seit wann es läuft, wie viele Prüfungen, synthetische Browserprüfungen und Abfragen von Netzwerkgeräten es gleichzeitig ausführt und wie viele es darf, die Ergebnisse, die auf das Senden warten, und die seit seinem Start verworfenen, sein längster Stillstand, sein Arbeitsspeicher und ob es pingen und einen Browser ausführen kann. Die Zahl, um die es in einem Befund von „OneUptime-Zustand“ geht, ist markiert: rot, wo Ergebnisse oder Prüfungen verloren gingen, sonst gelb. „OneUptime-Zustand“ liest zuerst die Replikate jeder verbundenen globalen Sonde, dann die der benutzerdefinierten Sonden, die zuletzt berichtet haben, bis zu 200 Sonden insgesamt, sodass die Befunde einer globalen Sonde nie fehlen, wo viele benutzerdefinierte Sonden verbunden sind.

Jeder Serverprozess meldet außerdem, was er von seinen eigenen Einstellungen liest. Der obere Bereich von **OneUptime-Zustand**, `npm run doctor` und `HelmChart/Public/diagnose.sh` melden, wenn:

- Serverprozesse mehr als 10 Minuten lang nebeneinander in verschiedenen Versionen gelaufen sind, mit den Rollen und Hosts jeder Version. Ein Rolling Upgrade ersetzt seine Pods binnen Minuten und wird nicht gemeldet;
- sich eine Einstellung, die alle Prozesse teilen müssen, mehr als 10 Minuten lang zwischen ihnen unterscheidet: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` und `HTTP_PROTOCOL` sowie `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` zwischen den App-, Ingest- und Worker-Prozessen. Der Befund nennt die Einstellung und die Prozesse auf jeder Seite, nie einen Wert. Jeder Prozess vergleicht einen Fingerabdruck mit Schlüssel, nie den Wert oder einen einfachen Hash davon, und die Fingerabdrücke verlassen nie den Server;
- `NODE_TLS_REJECT_UNAUTHORIZED=0` oder ein mitgeliefertes `ENCRYPTION_SECRET` in manchen Prozessen gesetzt ist und in anderen nicht, mit den Namen dieser Prozesse, gleich welcher Prozess antwortet;
- eine Einstellung in einem Prozess einen ungültigen Wert hat, mit den Rollen, die stattdessen ihren Standardwert verwenden, etwa `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- eine verbundene globale Sonde ein Release ausführt, das eine Minor-Version oder mehr von dem des Servers entfernt ist, nachdem das Release des Servers 10 Minuten lang gelaufen ist, oder ihre Replikate 10 Minuten lang nebeneinander verschiedene Releases ausgeführt haben. Vorabversionen und Test-Builds des Servers werden nicht verglichen.

So bringen Sie jeden Teil auf ein Release und dieselben Einstellungen:

- **Docker Compose:** Setzen Sie jede Einstellung einmal in `config.env`, nehmen Sie sie aus jeder `docker-compose.override.yml` heraus, die sie für einen einzelnen Dienst setzt, und führen Sie `npm start` aus. Es erstellt jeden Container auf dem Release neu, das `config.env` nennt (`APP_TAG`). `npm run update` aktualisiert auch die Sonden und den Runner, die Docker Compose betreibt.
- **Kubernetes:** Setzen Sie jede Einstellung einmal für alle Komponenten in Ihren Helm-Werten, nicht im `extraEnv` einer einzelnen Komponente, und führen Sie `helm upgrade` aus. Ersetzen neue Pods die alten nicht, zeigen `kubectl rollout status deployment/<name>` und `kubectl describe pod <pod>` den Grund. Pods, die einen alten Wert eines von Ihnen geänderten Secrets behalten haben, übernehmen den neuen, wenn sie neu starten: `kubectl rollout restart deployment/<name>`.
- **Eine Sonde oder ein Runner, die Sie selbst gestartet haben:** Ziehen Sie `oneuptime/probe:<release>` oder `oneuptime/runner:<release>` für das Release des Servers und starten Sie sie erneut.

## Verbindungen aus Ihrem Netzwerk heraus

Fünf Verbindungen werden aufgebaut, solange Sie keine Einstellung ändern:

- Einmal am Tag fragt die App die API von GitHub (`api.github.com`), ob eine neuere Version erschienen ist. Außerdem liest sie die von OneUptime veröffentlichten Sicherheitshinweise, damit Ihre Master-Admins erfahren, wenn einer davon die Version betrifft, die Sie betreiben ([Update- und Sicherheitsprüfungen](/docs/self-hosted/update-checks)). Abschalten lässt sich das mit `updateCheck.disabled: true` im Helm-Chart oder mit `DISABLE_UPDATE_CHECK=true` in `config.env` bei Docker Compose.
- Einmal am Tag meldet die App die Adresse Ihrer Installation und die laufende Version an `oneuptime.com`, damit OneUptime weiß, welche Installationen noch eine Version mit einer Sicherheitslücke ausführen. Über Ihre Benutzer, Projekte oder Monitoring-Daten wird nichts gesendet. Abschalten lässt sich das mit `instanceCheckIn.disabled: true` im Helm-Chart oder mit `DISABLE_INSTANCE_CHECK_IN=true` in `config.env` bei Docker Compose.
- Registriert sich jemand mit aktiviertem „Benachrichtigen Sie mich über Sicherheitsupdates und neue Versionen“ (so ist es voreingestellt), gehen Name und E-Mail-Adresse der Person, eine angegebene Firma und Telefonnummer sowie Adresse und Version Ihrer Installation an `oneuptime.com`. Deaktivieren Sie das Kästchen in einem Netzwerk ohne Internetzugang. Ist der tägliche Aufruf oben ausgeschaltet, bietet das Formular das Kästchen nicht mehr an, und es wird nichts gesendet.
- Unter Kubernetes greifen Sonden nach dem DNS Ihres Clusters auf die öffentlichen Resolver `8.8.8.8` und `1.1.1.1` zurück. Setzen Sie `dnsConfig.nameservers` auf `[]`, damit jede Abfrage bei Ihrem eigenen DNS bleibt.
- Jede Sonde fragt google.com, facebook.com, microsoft.com, youtube.com und apple.com, ob sie das Internet noch erreicht: beim Start, alle zehn Minuten und nach einer fehlgeschlagenen Prüfung einer öffentlichen Adresse ([Wenn eine Sonde ihren Internetzugang verliert](/docs/probe/custom-probe#wenn-eine-sonde-ihren-internetzugang-verliert)). Abschalten lässt sich das mit `probes.<name>.internetAccessCheckEnabled: false` im Helm-Chart oder mit `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` in `config.env` bei Docker Compose.

Alles andere baut nur dann Verbindungen nach außen auf, wenn Sie es einschalten, und zu jedem gibt es eine Seite, die die genauen freizugebenden Adressen nennt:

| Ausgehende Verbindung | Wofür | Mehr dazu |
| --- | --- | --- |
| E-Mail (SMTP oder die API von SendGrid) | Benachrichtigungen und Einladungen | [SMTP](/docs/emails/smtp) |
| Twilio | SMS und Telefonanrufe | [Twilio-Integration](/docs/self-hosted/twilio-integration) |
| Das Push-Relay von OneUptime, Expo oder der Push-Server eines Telefons ohne Google | Mobile Push-Benachrichtigungen | [Push-Benachrichtigungen](/docs/self-hosted/push-notifications) |
| Slack und Microsoft Teams | Benachrichtigungen und Aktionen im Workspace | [Slack-Integration](/docs/self-hosted/slack-integration) |
| Ein LLM-Anbieter, etwa OpenAI, Anthropic, Microsoft Foundry oder ein Modell, das Sie selbst betreiben | OneUptime AI | [LLM-Anbieter](/docs/ai/llm-provider) |
| `oneuptime.com` | Eine Enterprise-Lizenz online aktivieren | [Enterprise Edition](/docs/self-hosted/enterprise) |
| Let's Encrypt | Zertifikate, die OneUptime selbst bestellt: für die Adresse Ihrer Installation mit `PROVISION_SSL=true` (`ssl.provision` im Helm-Chart) und für eigene Domains von Statusseiten | [Zertifikate für Statusseiten](/docs/status-pages/branding-and-domains#ssl-zertifikate) |
| Die ausstellende Stelle eines Zertifikats, unter der Adresse, die das Zertifikat nennt | Fragen, ob sie das Zertifikat einer `https`-Adresse widerrufen hat, die einer Ihrer Monitore prüft | [SSL-Zertifikat-Überwachung](/docs/monitor/ssl-certificate-monitor) |
| Signatur-Updates von ClamAV, von `database.clamav.net` | Malware-Prüfung der Dateien, die Personen senden, sobald Sie das mit OneUptime gelieferte ClamAV einschalten | [Malware-Prüfung](/docs/forms/sharing-and-security#malware-prüfung) |
| Die Heartbeat-URL, die Sie festlegen, etwa die eines Monitors vom Typ Eingehende Anfrage auf OneUptime Cloud | Jemandem außerhalb von OneUptime Bescheid geben, wenn OneUptime, seine Datenbanken oder seine Worker stoppen | [OneUptime von außen überwachen](/docs/installation/docker-compose#oneuptime-von-außen-überwachen) |

Verbindungen in die andere Richtung – SendGrid, das eingehende E-Mails zustellt, oder Slack und Microsoft Teams, die zurückrufen – setzen voraus, dass der Ingress aus dem Internet erreichbar ist. Welche privaten Adressen die App und die Sonden erreichen dürfen, entscheiden Sie: siehe [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access).

Das Logo von OneUptime steckt in jeder E-Mail, die OneUptime versendet, selbst. Es wird also auch in einem Netzwerk ohne Internetzugang angezeigt, und beim Öffnen einer E-Mail wird kein anderer Host danach gefragt. Ein Logo, das Sie selbst hochladen, steckt ebenfalls in der E-Mail selbst: Ihr eigenes Logo, wenn es ein PNG, JPEG oder GIF ist, und das Logo einer Statusseite, wenn es ein PNG, JPEG, GIF, WebP oder SVG ist; OneUptime macht daraus ein Bild in der Größe des E-Mail-Kopfes. Alle anderen Bilder, die Sie hochladen, werden von Ihrer OneUptime-URL geladen; wer diese E-Mails liest, muss sie also erreichen können. Das gilt auch für das SVG-Logo einer Statusseite, dessen Schriftzug aus Text statt aus Formen besteht.

## Nächste Schritte

:::cards
- [Docker Compose](/docs/installation/docker-compose): Alle Komponenten auf einer Maschine installieren.
- [Dimensionierung und Kapazitätsplanung](/docs/installation/sizing): Wie viel CPU, Arbeitsspeicher und Speicherplatz jede Stufe braucht.
- [Eigene Sonden](/docs/probe/custom-probe): Eine Sonde in einem anderen Netzwerk betreiben.
- [Enterprise Edition](/docs/self-hosted/enterprise): Was die Enterprise-Images hinzufügen und wie die Lizenzierung funktioniert.
:::

# Was nehme ich wann?

Manches in OneUptime sieht sich ähnlich. Diese Seite stellt jede dieser Gruppen nebeneinander, mit dem, wofür jedes Teil gedacht ist, damit Sie gleich beim ersten Mal das Richtige wählen. Jede Tabelle passt auf einen Bildschirm, und ihre erste Spalte öffnet die Seite, die diese Wahl ausführlich behandelt.

:::cards
- [Vorfall, Warnung oder eine andere Art von Problem?](#vorfall-warnung-oder-eine-andere-art-von-problem): Was aus einem Problem in OneUptime wird.
- [Workflow, Runbook, Playbook oder KI-Regel?](#workflow-runbook-playbook-oder-ki-regel): Womit Sie automatisieren.
- [Monitor-Gruppe, Dienst oder Beschriftung?](#monitor-gruppe-dienst-oder-beschriftung): Wie Sie gruppieren, was Sie überwachen.
- [Sonde, Agent, Collector oder Runner?](#sonde-agent-collector-oder-runner): Was Sie installieren, und welchen Schlüssel jedes Teil braucht.
- [Dashboard, öffentliches Dashboard oder Statusseite?](#dashboard-öffentliches-dashboard-oder-statusseite): Was Sie teilen, und mit wem.
- [Server- / VM-Monitor oder Hosts?](#server-vm-monitor-oder-hosts): Zwei Wege, einen Rechner zu überwachen.
- [Website-, API-, Synthetic- oder Real User Monitoring?](#website-api-synthetic-oder-real-user-monitoring): Wie Sie überwachen, was Nutzer erreichen.
- [Drop-Filter, Scrub-Regel, Log-Pipeline oder Scrub It?](#drop-filter-scrub-regel-log-pipeline-oder-scrub-it): Wo Sie Telemetrie filtern, schwärzen oder umformen.
- [Welche KI-Funktion soll ich nutzen?](#welche-ki-funktion-soll-ich-nutzen): Alle KI-Funktionen in OneUptime nebeneinander.
- [Cloud, App Platforms oder Serverless?](#cloud-app-platforms-oder-serverless): Welche Cloud-Ansicht Sie öffnen sollten.
- [Welches Datenbankprodukt soll ich nutzen?](#welches-datenbankprodukt-soll-ich-nutzen): Observability, Zustandschecks, SQL-Prüfungen, Datenqualität und Sicherheit.
:::

## Vorfall, Warnung oder eine andere Art von Problem?

Die meisten Probleme sind ein Vorfall oder eine Warnung: Wählen Sie danach, wen das Problem betrifft. Die anderen sind Datensätze, die OneUptime für Sie führt, und jeder davon kann zu einem Vorfall oder einer Warnung führen.

| Datensatz | Was es ist | Wann es passt |
| --- | --- | --- |
| [Vorfall](/docs/incidents/index) | Ein Problem, das Ihre Nutzer betrifft. Er kann die Bereitschaft alarmieren und auf Ihren Statusseiten erscheinen. | Kunden bemerken es oder werden es bald bemerken: ein Ausfall, eine Verlangsamung, ein Checkout, der fehlschlägt. |
| [Warnung](/docs/alerts/index) | Ein Problem für Ihr Team. Sie kann die Bereitschaft alarmieren, erscheint aber nie auf einer Statusseite. | Ihr Team sollte handeln, bevor Nutzer etwas bemerken: eine Festplatte, die vollläuft, ein Zertifikat kurz vor dem Ablauf. |
| [Episode](/docs/incidents/episodes) | Eine Gruppe zusammengehöriger Vorfälle oder zusammengehöriger Warnungen, die als eins bearbeitet wird. | Eine Ursache hat viele Vorfälle oder Warnungen ausgelöst. Gruppierungsregeln eröffnen Episoden für Sie. |
| [Ausnahme](/docs/telemetry/exceptions) | Jedes Auftreten eines Fehlers, den Ihr Code wirft, zusammengefasst, mit seinem Stacktrace. | Sie wollen einen Bug beheben. Eine Ausnahmen-Überwachung kann eine Warnung oder einen Vorfall auslösen, wenn Fehler sprunghaft ansteigen. |
| [KI-Einblick](/docs/ai/ai-sre#einblicke-proaktive-erkennung) | Ein Problem, das OneUptime in Ihrer Telemetrie gefunden hat, bevor irgendetwas alarmiert hat, etwa eine Spitze bei Fehlerprotokollen. | Sie wollen frühe Warnzeichen. Ein Einblick alarmiert nie jemanden und eröffnet nie einen Vorfall: Er wartet in einem Posteingang. |
| [Sicherheitsfall](/docs/telemetry/security-cases) | Eine Bedrohung, die eine Untersuchung wert ist, mit jeder Erkennung zum selben Benutzer, Host oder zur selben Adresse darin. | Ihr Sicherheitsteam untersucht. **Vorfall melden** an einem Fall eröffnet einen Vorfall, wenn Nutzer betroffen sind. |

Eine Warnung lässt sich mit dem Vorfall verknüpfen, zu dem sie sich als zugehörig erweist, sodass beim Start mit einer Warnung nichts verloren geht.

## Workflow, Runbook, Playbook oder KI-Regel?

Alle vier können von selbst laufen. Wählen Sie danach, worauf sie wirken und wer die Schritte geschrieben hat.

| Werkzeug | Was es tut | Wann es passt |
| --- | --- | --- |
| [Workflow](/docs/workflows/index) | Bausteine auf einer Arbeitsfläche, die laufen, wenn ihr Trigger auslöst: Ein Vorfall wird angelegt, ein Zeitplan ist fällig, ein anderes Tool ruft eine URL auf. | Sie wollen OneUptime mit anderen Tools verbinden oder auf seine Datensätze reagieren, ohne Code zu schreiben. |
| [Runbook](/docs/runbooks/index) | Ihr Reaktionsverfahren als Schritte, von manuellen Checklisten bis zu Skripten, HTTP-Anfragen und kubectl, ausgeführt für einen Vorfall, eine Warnung oder ein Wartungsereignis. | Einsatzkräfte sollen jedes Mal dieselben Schritte befolgen. Runbook-Regeln starten ein Runbook für die passenden Vorfälle. |
| [Playbook](/docs/telemetry/security-cases#playbooks) | Schritte, die auf einen Sicherheitsfall reagieren: die Beweise sichern, die Bereitschaft alarmieren, einen Benutzer sperren. | Ihr Sicherheitsteam reagiert auf dieselbe Art von Bedrohung jedes Mal auf dieselbe Weise. |
| [KI-Regel](/docs/ai/ai-sre#welche-vorfälle-untersucht-und-behoben-werden) | Entscheidet, welche neuen Vorfälle und Warnungen OneUptime AI untersucht und behebt, und ob sie vorher fragt. | OneUptime AI soll nur an manchen Vorfällen arbeiten oder ohne Nachfrage beheben. Ohne Regel untersucht sie alle. |

## Monitor-Gruppe, Dienst oder Beschriftung?

Alle drei fassen Dinge zusammen, für verschiedene Leser. Sie wirken auch zusammen: Die Monitore eines Dienstes können eine Monitor-Gruppe bilden, und alle können dieselbe Beschriftung tragen.

| Wahl | Was es ist | Wann es passt |
| --- | --- | --- |
| [Monitor-Gruppe](/docs/monitor/monitor-groups) | Mehrere Monitore, zu einem Status zusammengefasst, dem schlimmsten unter ihnen, mit eigener Verfügbarkeit. | Kunden sollen auf einer Statusseite eine Zeile für etwas sehen, das aus mehreren Monitoren besteht, etwa Checkout. |
| [Dienst](/docs/telemetry/services) | Eine Anwendung, die OneUptime in Ihrer Telemetrie gefunden hat, mit ihren Protokollen, Traces, Metriken, Vorfällen und Eigentümern auf einer Seite. | Sie wollen alles über eine Anwendung an einem Ort. Sie erscheint von selbst anhand ihres `service.name`. |
| [Beschriftung](/docs/configuration/label-and-owner-rules) | Ein Schlagwort, das Sie an Monitore und die meisten anderen Datensätze hängen. Ein Datensatz kann viele tragen. | Sie wollen Listen filtern, die Berechtigungen eines Teams beschränken oder Datensätze in Regeln herausgreifen. |

Monitor-Gruppen sind anfangs ausgeschaltet: Schalten Sie sie unter **Projekteinstellungen → Grundlegend → Produkte** ein.

## Sonde, Agent, Collector oder Runner?

Das meiste in OneUptime braucht keine Installation: Installieren Sie nur dann etwas, wenn Sie erreichen wollen, was OneUptime von außen nicht sehen kann. Jedes Teil verbindet sich ausgehend, mit einem Schlüssel seiner eigenen Art.

| Installation | Was es tut | Wann Sie es installieren | Welchen Schlüssel es braucht |
| --- | --- | --- | --- |
| [Benutzerdefinierte Sonde](/docs/probe/custom-probe) | Führt die Prüfungen Ihrer Monitore aus Ihrem Netzwerk heraus aus. | Was Sie prüfen, liegt hinter Ihrer Firewall. Die eigenen Sonden von OneUptime prüfen, was öffentlich ist. | Eigene Sonden-ID und eigener Schlüssel |
| [Infrastruktur-Agent](/docs/monitor/server-monitor) | Meldet CPU, Arbeitsspeicher, Festplatten und Prozesse eines Rechners an eine ältere Server- / VM-Überwachung. | Sie betreiben einen bestehenden Server- / VM-Monitor; für neue Server verwenden Sie Hosts. | Der geheime Schlüssel des Monitors |
| [OpenTelemetry Collector](/docs/telemetry/hosts) | Sendet die Metriken, Protokolle und Prozesse eines Rechners. **Host hinzufügen** installiert ihn mit einem Befehl. | Sie wollen einen Rechner unter **Hosts**, mit seiner Telemetrie. | Ein Ingestion-Schlüssel |
| [Kubernetes-Agent](/docs/telemetry/kubernetes-agent) | Sammelt die Metriken, Ereignisse, Protokolle und Traces eines Clusters. Sie installieren ihn mit Helm. | Sie betreiben Kubernetes. | Ein Ingestion-Schlüssel |
| [Runner](/docs/runbooks/agents) | Führt Runbook-Schritte wie Bash, SSH und kubectl in Ihrer Infrastruktur aus. | Ihre Runbooks müssen Ihre eigenen Hosts und Cluster erreichen. | Eigene Runner-ID und eigener Schlüssel |

### Ingestion-Schlüssel oder API-Schlüssel?

| Schlüssel | Was Sie damit tun können | Wo Sie ihn anlegen |
| --- | --- | --- |
| [Ingestion-Schlüssel](/docs/telemetry/ingestion-keys) | Telemetrie in das Projekt senden, und sonst nichts. | **Projekteinstellungen → Telemetrie & APM → Ingestion-Schlüssel** |
| [API-Schlüssel](/docs/permissions/index#api-schlüssel) | Das Projekt über die API, die CLI, Terraform oder einen KI-Assistenten lesen und ändern, mit den Berechtigungen, die Sie ihm geben. | **Projekteinstellungen → Erweitert → API-Schlüssel** |

Keiner funktioniert anstelle des anderen.

## Dashboard, öffentliches Dashboard oder Statusseite?

Wählen Sie danach, wer es sehen soll.

| Teilen | Wer es sieht | Wann es passt |
| --- | --- | --- |
| [Dashboard](/docs/dashboards/index) | Personen, die sich bei Ihrem Projekt anmelden. | Ihr Team beobachtet Diagramme und Listen: ein Bildschirm für die Bereitschaft, die eigene Ansicht eines Teams. |
| [Öffentliches Dashboard](/docs/dashboards/sharing) | Jeder mit dem Link, es sei denn, Sie fügen ein Passwort hinzu, beschränken es auf bestimmte IP-Adressen oder hosten es auf Ihrer eigenen Domain. | Personen außerhalb des Projekts sollen Ihre Diagramme sehen, etwa ein Partner oder ein Bildschirm an der Wand. |
| [Statusseite](/docs/status-pages/index) | Ihre Kunden, öffentlich, oder nur die privaten Benutzer, die Sie hereinlassen. | Kunden wollen wissen, ob Ihre Dienste funktionieren, und über Vorfälle und Wartungen informiert werden. |

Eine Statusseite spricht in Vorfällen und in den Namen, die Sie Ihren Monitoren geben; ein Dashboard zeigt die Zahlen dahinter.

## Server- / VM-Monitor oder Hosts?

Verwenden Sie Hosts für alle neuen Linux-, Windows- und macOS-Server. Server- / VM-Monitore sind veraltet: Bestehende funktionieren weiter, aber beim Erstellen neuer Monitore werden sie nicht mehr angeboten.

| Wahl | Was es liefert | Verwenden, wenn |
| --- | --- | --- |
| [Server- / VM-Monitor](/docs/monitor/server-monitor) | Älterer Monitor, der vom Infrastruktur-Agenten gespeist wird, mit Kriterien für Warnungen oder Vorfälle bei CPU, Speicher, Festplatte oder Prozessen. | Sie bereits Server- / VM-Monitore betreiben und sie unverändert weiterführen möchten. |
| [Hosts](/docs/telemetry/hosts) | Empfohlen für alle neuen Server: über OpAMP verwalteter OpenTelemetry Collector mit Metriken, Logs, Prozessen, Host-Monitoren und Verknüpfungen zu Diensten und Traces. | Sie einen neuen Server oder eine neue VM anbinden oder flottenweite Infrastruktur-Observability mit Remote-Konfiguration möchten. |

Ein Server- / VM-Monitor nutzt den geheimen Schlüssel des Monitors; Hosts nutzt einen Ingestion Key.

## Website-, API-, Synthetic- oder Real User Monitoring?

Die ersten drei führen Prüfungen nach Zeitplan von Sonden aus. Das vierte misst, was echte Browser und mobile Apps tatsächlich erleben.

| Wahl | Wie es prüft | Verwenden, wenn |
| --- | --- | --- |
| [Website-Monitor](/docs/monitor/website-monitor) | Ruft eine URL über eine Sonde auf und prüft HTTP-Status, Antwortzeit, Header und Seitentext. | Sie schnelle Verfügbarkeitsprüfungen für eine Webseite oder einen Shop möchten. |
| [API-Monitor](/docs/monitor/api-monitor) | Sendet eine HTTP-Anfrage mit eigener Methode, Headern und Body und wertet JSON-Felder, Status und Latenz aus. | Sie REST-, GraphQL- oder Webhook-Endpunkte überprüfen wollen. |
| [Synthetic-Monitor](/docs/monitor/synthetic-monitor) | Führt ein Playwright-Skript in einem echten Headless-Browser über mehrstufige Abläufe wie Anmeldung und Checkout aus. | Sie interaktive Nutzerabläufe, JavaScript-Rendering oder Screenshots testen müssen. |
| [Real User Monitoring](/docs/rum/index) | Erfasst Seitenladezeiten, Core Web Vitals, Netzwerkaufrufe und Frontend-Fehler echter Besuchersitzungen. | Sie sehen möchten, wie echte Nutzer Ihre App über Geräte und Regionen hinweg erleben. |

Nutzen Sie Sonden, um Ausfälle auch ohne Datenverkehr zu erkennen, und Real User Monitoring für das echte Nutzererlebnis.

## Drop-Filter, Scrub-Regel, Log-Pipeline oder Scrub It?

Alle vier steuern, was in Ihrer Telemetrie gespeichert wird. Wählen Sie danach, ob Sie Daten verwerfen, Felder maskieren, Logs transformieren oder automatischen PII-Schutz ausführen möchten.

| Werkzeug | Was es tut | Verwenden, wenn |
| --- | --- | --- |
| [Drop-Filter](/docs/telemetry/drop-filters-and-scrub-rules) | Verwirft passende Logs, Metriken oder Traces bereits beim Eingang, bevor sie gespeichert oder abgerechnet werden. | Laute Health-Checks oder Debug-Telemetrie Speicher und Budget verschwenden. |
| [Scrub-Regel](/docs/telemetry/drop-filters-and-scrub-rules) | Maskiert oder hasht sensible Felder in Logs, Traces oder Metriken bereits beim Eingang. | Sie genau wissen, welche Schlüssel oder Muster wie Tokens oder E-Mails beim Eintreffen geschwärzt werden sollen. |
| [Log-Pipeline](/docs/telemetry/log-pipelines) | Parst, reichert an, benennt um und ordnet Log-Attribute mit geordneten Prozessoren neu zu. | Rohe Logzeilen strukturierte Felder, Schweregrade oder Normalisierung benötigen. |
| [Scrub It](/docs/data-security/telemetry) | Automatische PII- und Geheimniserkennung von Data Security über Telemetrieströme mit Richtlinien und Befunden. | Sie fortlaufende Erkennung sensibler Daten und Compliance-Schwärzung über die gesamte Telemetrie wünschen. |

Drop-Filter und Scrub-Regeln laufen beim Eingang vor der Speicherung; Log-Pipelines formen den Rest um.

## Welche KI-Funktion soll ich nutzen?

OneUptime bietet sechs KI-Funktionen für verschiedene Aufgaben: Fragen stellen, Vorfälle untersuchen, Betriebsaufgaben ausführen, Code korrigieren, externe Agenten anbinden und eigene LLMs überwachen.

| Funktion | Was sie tut | Verwenden, wenn |
| --- | --- | --- |
| [Ask AI](/docs/ai/ask-ai) | Interaktiver Chat über Logs, Metriken, Traces, Vorfälle und Monitore Ihres Projekts mit Quellenangaben. | Sie schnelle Antworten und Abfragen über Ihre laufenden Betriebsdaten benötigen. |
| [OneUptime AI](/docs/ai/ai-sre) | Untersucht neue Vorfälle und Warnungen automatisch über die Telemetrie hinweg und postet Ergebnisse in die Zeitleiste. | Sie bei jeder Alarmierung eine automatische Ursachenanalyse wünschen. |
| [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents) | Autonome Agenten, die Infrastrukturprobleme mit Ihren Runbooks und Runnern diagnostizieren und beheben. | Sie geführte oder automatische Betriebsbehebungen auf Hosts und Clustern wünschen. |
| [Code](/docs/ai/ai-agent) | Verbindet sich mit Ihren Code-Repositories, diagnostiziert Fehler aus Ausnahmen oder Vorfällen und öffnet Pull Requests. | KI Fehler bis zu Quellcodezeilen zurückverfolgen und Korrekturen entwerfen soll. |
| [MCP Server](/docs/ai/mcp-server) | Stellt OneUptime-Werkzeuge über das Model Context Protocol externen KI-Clients wie Claude, Cursor und VS Code bereit. | Ihr eigener Code- oder Betriebsassistent OneUptime lesen und bedienen soll. |
| [AI / LLM Observability](/docs/telemetry/ai-llm-observability) | Überwacht Ihre eigenen KI-Anwendungen: Modell-Latenz, Token-Verbrauch, Kosten, Prompts und Fehler über OpenTelemetry. | Sie LLM-Funktionen entwickeln und deren Leistung und Kosten überwachen möchten. |

Die ersten fünf helfen Ihnen beim Betrieb mit OneUptime; AI / LLM Observability überwacht Ihre eigenen KI-Apps.

## Cloud, App Platforms oder Serverless?

Alle drei zeigen, was Sie bei Cloud-Anbietern betreiben. Wählen Sie nach der Abstraktionsebene Ihrer Workload.

| Ansicht | Was sie erfasst | Verwenden, wenn |
| --- | --- | --- |
| [Cloud](/docs/telemetry/cloud-accounts) | Cloud-Anbieterkonten (AWS, GCP, Azure), Infrastrukturressourcen, IAM-Status und Cloud-Kosten. | Sie kontoweite Sichtbarkeit über VMs, Buckets, Netzwerke und Abrechnung benötigen. |
| [App Platforms](/docs/telemetry/cloud-environments) | Die verwalteten Plattformen, auf denen Ihre Apps laufen: Amazon ECS und Fargate, Elastic Beanstalk, App Runner, Google Cloud Run, App Engine, Azure Container Apps, Container Instances und App Service. | Ihre Apps auf einer PaaS laufen, bei der Builds, Deployments und Logs auf der Plattform liegen. |
| [Serverless](/docs/telemetry/serverless-functions) | Function-as-a-Service-Workloads wie AWS Lambda, Cloud Functions und Azure Functions. | Sie Aufrufe, Kaltstarts, Dauer und Fehler pro Funktion verfolgen. |

Verbinden Sie ein Cloud-Konto, und Cloud führt auf, was darin ist, auch die Funktionen. Eine App auf einer verwalteten Plattform erscheint in App Platforms und eine Funktion in Serverless, sobald ihre ersten OpenTelemetry-Daten eintreffen.

## Welches Datenbankprodukt soll ich nutzen?

Datenbanken erscheinen an fünf Stellen in OneUptime, weil Telemetrie, Verfügbarkeitsprüfungen, Abfrageprüfungen, Datenqualität und Sicherheit unterschiedliche Fragen beantworten.

| Produkt | Was es prüft | Verwenden, wenn |
| --- | --- | --- |
| [Databases](/docs/telemetry/databases) | Datenbank-Telemetrie: Abfragelatenz, langsame Abfragen, Verbindungen, Sperren und Durchsatz über OpenTelemetry. | Sie tiefe Leistungs-Observability für PostgreSQL, MySQL, MongoDB oder Redis benötigen. |
| [Database Health Monitor](/docs/monitor/database-health-monitor) | Prüft Erreichbarkeit, Replikationsverzögerung, Pool-Auslastung und Engine-Zustand nach Zeitplan. | Sie Warnungen benötigen, sobald eine Datenbank unerreichbar oder ungesund wird. |
| [SQL-Monitor](/docs/monitor/sql-monitor) | Führt eine eigene SQL-Abfrage nach Zeitplan aus und prüft zurückgegebene Zeilen oder Werte anhand von Kriterien. | Sie geschäftliche oder betriebliche Invarianten direkt aus Abfrageergebnissen prüfen möchten. |
| [Data Observability](/docs/data-observability/index) | Überwacht Tabellenaktualität, Volumen, Schema-Änderungen und Anomalien in Data Warehouses und Pipelines. | Datenteams erfahren müssen, wenn analytische Tabellen veralten oder still ausfallen. |
| [Data Security](/docs/data-security/index) | Erkennt sensible Daten, überwacht riskante Zugriffsmuster und setzt Compliance-Richtlinien in Datenspeichern durch. | Sicherheitsteams offengelegte PII finden und Datenbankzugriffe prüfen müssen. |

Starten Sie mit Databases für Leistung, Database Health Monitor für Verfügbarkeit und Data Observability für Warehouse-Aktualität.

## Nächste Schritte

:::cards
- [Glossar](/docs/introduction/glossary): Jedes Wort, das OneUptime verwendet, in ein oder zwei Sätzen.
- [Grundkonzepte](/docs/introduction/core-concepts): Wie die Teile zusammenhängen, auf einer Seite.
- [Schnellstart](/docs/introduction/quickstart): Ein Monitor, eine Alarmierung und eine Statusseite in fünfzehn Minuten.
:::

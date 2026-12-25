# Welke gebruik ik?

Sommige dingen in OneUptime lijken op elkaar. Deze pagina zet elke reeks naast elkaar, met waar elk ervan voor dient, zodat u meteen de juiste kiest. Elke tabel past op één scherm, en de eerste kolom opent de pagina die die keuze uitgebreid behandelt.

:::cards
- [Incident, waarschuwing of een ander soort probleem?](#incident-waarschuwing-of-een-ander-soort-probleem): Wat een probleem in OneUptime wordt.
- [Workflow, runbook, playbook of AI-regel?](#workflow-runbook-playbook-of-ai-regel): Waarmee u automatiseert.
- [Monitorgroep, service of label?](#monitorgroep-service-of-label): Hoe u groepeert wat u bewaakt.
- [Sonde, agent, collector of Runner?](#sonde-agent-collector-of-runner): Wat u installeert, en welke sleutel elk ervan gebruikt.
- [Dashboard, openbaar dashboard of statuspagina?](#dashboard-openbaar-dashboard-of-statuspagina): Wat u deelt, en met wie.
- [Server- / VM-monitor of Hosts?](#server-vm-monitor-of-hosts): Twee manieren om een machine te bewaken.
- [Website-, API-, Synthetische of Real User Monitoring?](#website-api-synthetische-of-real-user-monitoring): Hoe je bewaakt wat gebruikers bereiken.
- [Drop-filter, scrubregel, logpijplijn of Scrub It?](#drop-filter-scrubregel-logpijplijn-of-scrub-it): Waar je telemetrie filtert, maskeert of hervormt.
- [Welke AI-functie moet ik gebruiken?](#welke-ai-functie-moet-ik-gebruiken): Alle AI-mogelijkheden in OneUptime naast elkaar.
- [Cloud, App Platforms of Serverless?](#cloud-app-platforms-of-serverless): Welke cloudweergave je opent.
- [Welk databaseproduct moet ik gebruiken?](#welk-databaseproduct-moet-ik-gebruiken): Observability, statuscontroles, SQL-controles, datakwaliteit en beveiliging.
:::

## Incident, waarschuwing of een ander soort probleem?

De meeste problemen zijn een incident of een waarschuwing: kies op basis van wie het probleem raakt. De andere zijn records die OneUptime voor u bijhoudt, en elk ervan kan tot een incident of een waarschuwing leiden.

| Record | Wat het is | Gebruik het wanneer |
| --- | --- | --- |
| [Incident](/docs/incidents/index) | Een probleem dat uw gebruikers raakt. Het kan degene oproepen die dienst heeft en op uw statuspagina's verschijnen. | Klanten merken het, of zullen het snel merken: een storing, een vertraging, een checkout die mislukt. |
| [Waarschuwing](/docs/alerts/index) | Een probleem voor uw team. Het kan degene oproepen die dienst heeft, maar verschijnt nooit op een statuspagina. | Uw team moet ingrijpen voordat gebruikers het merken: een schijf die volloopt, een certificaat dat bijna verloopt. |
| [Episode](/docs/incidents/episodes) | Een groep gerelateerde incidenten, of gerelateerde waarschuwingen, die als één geheel wordt afgehandeld. | Eén oorzaak leidde tot veel incidenten of waarschuwingen. Groeperingsregels openen episodes voor u. |
| [Uitzondering](/docs/telemetry/exceptions) | Elk voorkomen van één fout die uw code opwerpt, gegroepeerd, met de stacktrace. | U wilt een bug oplossen. Een Exceptions-monitor kan een waarschuwing of een incident openen wanneer fouten pieken. |
| [AI-inzicht](/docs/ai/ai-sre#inzichten-proactieve-detectie) | Een probleem dat OneUptime in uw telemetrie vond voordat er iemand werd opgeroepen, zoals een piek in foutlogs. | U wilt vroege waarschuwingen. Een inzicht roept nooit iemand op en opent nooit een incident: het wacht in een inbox. |
| [Beveiligingszaak](/docs/telemetry/security-cases) | Eén dreiging die het onderzoeken waard is, met daarin elke detectie over dezelfde gebruiker, host of hetzelfde adres. | Uw beveiligingsteam onderzoekt het. **Incident melden** op een zaak opent een incident wanneer gebruikers worden geraakt. |

Een waarschuwing kan worden gekoppeld aan het incident waar ze bij bleek te horen, dus beginnen met een waarschuwing kost u niets.

## Workflow, runbook, playbook of AI-regel?

Alle vier kunnen vanzelf draaien. Kies op basis van waarop ze inwerken en wie de stappen heeft geschreven.

| Hulpmiddel | Wat het doet | Gebruik het wanneer |
| --- | --- | --- |
| [Workflow](/docs/workflows/index) | Blokken op een canvas die draaien wanneer hun trigger afgaat: een incident wordt aangemaakt, een schema is aan de beurt, een andere tool roept een URL aan. | U wilt OneUptime aan andere tools koppelen, of op de records ervan reageren, zonder code te schrijven. |
| [Runbook](/docs/runbooks/index) | Uw responsprocedure als stappen, van handmatige checklists tot scripts, HTTP-verzoeken en kubectl, uitgevoerd bij een incident, een waarschuwing of een onderhoudsgebeurtenis. | Responders moeten elke keer dezelfde stappen volgen. Runbook-regels starten een runbook bij de incidenten die overeenkomen. |
| [Playbook](/docs/telemetry/security-cases#playbooks) | Stappen die reageren op een beveiligingszaak: het bewijs veiligstellen, degene oproepen die dienst heeft, een gebruiker blokkeren. | Uw beveiligingsteam reageert elke keer op dezelfde manier op hetzelfde soort dreiging. |
| [AI-regel](/docs/ai/ai-sre#welke-incidenten-worden-onderzocht-en-hersteld) | Bepaalt welke nieuwe incidenten en waarschuwingen OneUptime AI onderzoekt en oplost, en of het eerst toestemming vraagt. | OneUptime AI moet maar aan een deel van de incidenten werken, of oplossen zonder te vragen. Zonder regel onderzoekt het ze allemaal. |

## Monitorgroep, service of label?

Alle drie brengen dingen samen, voor verschillende lezers. Ze werken ook samen: de monitoren van een service kunnen samen één monitorgroep vormen, en ze kunnen allemaal hetzelfde label dragen.

| Keuze | Wat het is | Gebruik het wanneer |
| --- | --- | --- |
| [Monitorgroep](/docs/monitor/monitor-groups) | Meerdere monitoren samengevoegd tot één status, de slechtste onder hen, met een eigen beschikbaarheid. | Klanten moeten één rij op een statuspagina zien voor iets wat uit meerdere monitoren bestaat, zoals Checkout. |
| [Service](/docs/telemetry/services) | Een applicatie die OneUptime in uw telemetrie heeft gevonden, met de logs, traces, metrics, incidenten en eigenaren ervan op één pagina. | U wilt alles over één applicatie op één plek. Hij verschijnt vanzelf op basis van zijn `service.name`. |
| [Label](/docs/configuration/label-and-owner-rules) | Een tag die u op monitoren en de meeste andere records zet. Een record kan er veel dragen. | U wilt lijsten filteren, de machtigingen van een team beperken, of records in regels selecteren. |

Monitorgroepen staan standaard uit: zet ze aan onder **Projectinstellingen → Basis → Producten**.

## Sonde, agent, collector of Runner?

Voor het grootste deel van OneUptime hoeft u niets te installeren: installeer alleen iets om te bereiken wat OneUptime niet van buitenaf kan zien. Elk onderdeel maakt een uitgaande verbinding, met een sleutel van zijn eigen soort.

| Installatie | Wat het doet | Installeer het wanneer | Sleutel die het gebruikt |
| --- | --- | --- | --- |
| [Aangepaste sonde](/docs/probe/custom-probe) | Voert de controles van uw monitoren uit vanuit uw netwerk. | Wat u controleert, staat achter uw firewall. De eigen sondes van OneUptime controleren wat openbaar is. | Een eigen sonde-ID en sleutel |
| [Infrastructuuragent](/docs/monitor/server-monitor) | Rapporteert de CPU, het geheugen, de schijven en de processen van één machine aan een verouderde Server- / VM-monitor. | U onderhoudt een bestaande Server- / VM-monitor; gebruik Hosts voor nieuwe servers. | De geheime sleutel van de monitor |
| [OpenTelemetry Collector](/docs/telemetry/hosts) | Verstuurt de metrics, logs en processen van een machine. **Host toevoegen** installeert hem met één opdracht. | U wilt een machine onder **Hosts**, met de telemetrie ervan. | Een ingestiesleutel |
| [Kubernetes-agent](/docs/telemetry/kubernetes-agent) | Verzamelt de metrics, gebeurtenissen, logs en traces van een cluster. U installeert hem met Helm. | U draait Kubernetes. | Een ingestiesleutel |
| [Runner](/docs/runbooks/agents) | Voert runbook-stappen uit, zoals Bash, SSH en kubectl, binnen uw infrastructuur. | Uw runbooks moeten uw eigen hosts en clusters bereiken. | Een eigen Runner-ID en sleutel |

### Ingestiesleutel of API-sleutel?

| Sleutel | Wat u ermee kunt doen | Waar u hem aanmaakt |
| --- | --- | --- |
| [Ingestiesleutel](/docs/telemetry/ingestion-keys) | Telemetrie naar het project sturen, en verder niets. | **Projectinstellingen → Telemetrie & APM → Ingestiesleutels** |
| [API-sleutel](/docs/permissions/index#api-sleutels) | Het project lezen en wijzigen via de API, de CLI, Terraform of een AI-assistent, met de machtigingen die u hem geeft. | **Projectinstellingen → Geavanceerd → API-sleutels** |

Geen van beide werkt in plaats van de andere.

## Dashboard, openbaar dashboard of statuspagina?

Kies op basis van wie het moet zien.

| Delen | Wie het ziet | Gebruik het wanneer |
| --- | --- | --- |
| [Dashboard](/docs/dashboards/index) | Mensen die zich bij uw project aanmelden. | Uw team volgt grafieken en lijsten: een scherm voor de dienstdoende, de eigen weergave van een team. |
| [Openbaar dashboard](/docs/dashboards/sharing) | Iedereen met de link, tenzij u een wachtwoord toevoegt, het tot bepaalde IP-adressen beperkt of het op uw eigen domein host. | Mensen buiten het project moeten uw grafieken zien, zoals een partner of een scherm aan de muur. |
| [Statuspagina](/docs/status-pages/index) | Uw klanten, openbaar, of alleen de privégebruikers die u toelaat. | Klanten willen weten of uw services werken, en bericht krijgen over incidenten en onderhoud. |

Een statuspagina spreekt in incidenten en in de namen die u aan uw monitoren geeft; een dashboard toont de cijfers erachter.

## Server- / VM-monitor of Hosts?

Gebruik Hosts voor alle nieuwe Linux-, Windows- en macOS-servers. Server- / VM-monitors zijn verouderd: bestaande monitors blijven werken en Monitor aanmaken biedt ze niet langer aan.

| Keuze | Wat het biedt | Gebruik het wanneer |
| --- | --- | --- |
| [Server- / VM-monitor](/docs/monitor/server-monitor) | Verouderde monitor gevoed door de Infrastructure Agent, met criteria die waarschuwingen of incidenten openen voor CPU, geheugen, schijf of processen. | Je al Server- / VM-monitors hebt draaien en die zo wilt houden. |
| [Hosts](/docs/telemetry/hosts) | Aanbevolen voor alle nieuwe servers: OpenTelemetry Collector beheerd via OpAMP, met statistieken, logs, processen, Host-monitors en koppelingen naar services en traces. | Je een nieuwe server of VM toevoegt of vlootbrede infrastructuurobservability met beheer op afstand wilt. |

Een Server- / VM-monitor gebruikt de geheime sleutel van de monitor; Hosts gebruikt een ingestiesleutel.

## Website-, API-, Synthetische of Real User Monitoring?

De eerste drie voeren geplande controles uit vanaf sondes. De vierde meet wat echte browsers en mobiele apps werkelijk ervaren.

| Keuze | Hoe het controleert | Gebruik het wanneer |
| --- | --- | --- |
| [Websitemonitor](/docs/monitor/website-monitor) | Laadt een URL vanaf een sonde en controleert HTTP-status, responstijd, headers en paginatekst. | Je snelle uptimecontroles wilt voor een webpagina of webwinkel. |
| [API-monitor](/docs/monitor/api-monitor) | Verstuurt een HTTP-verzoek met eigen methode, headers en body en controleert JSON-velden, status en latentie. | Je REST-, GraphQL- of webhook-endpoints wilt controleren. |
| [Synthetische monitor](/docs/monitor/synthetic-monitor) | Draait een Playwright-script in een echte headless browser door meerstapsstromen zoals inloggen en afrekenen. | Je interactieve gebruikersstromen, JavaScript-rendering of schermafbeeldingen moet testen. |
| [Real User Monitoring](/docs/rum/index) | Verzamelt paginaladingen, Core Web Vitals, netwerkaanroepen en frontendfouten uit echte bezoekerssessies. | Je wilt zien hoe echte gebruikers je app ervaren over apparaten en regio's heen. |

Gebruik sondes om storingen ook zonder verkeer op te sporen en Real User Monitoring voor de echte gebruikerservaring.

## Drop-filter, scrubregel, logpijplijn of Scrub It?

Alle vier bepalen wat er in je telemetrie wordt opgeslagen. Kies naargelang je gegevens wilt weggooien, velden wilt maskeren, logs wilt omvormen of automatische PII-bescherming wilt draaien.

| Hulpmiddel | Wat het doet | Gebruik het wanneer |
| --- | --- | --- |
| [Drop-filter](/docs/telemetry/drop-filters-and-scrub-rules) | Gooit overeenkomende logs, statistieken of traces bij inname weg voordat ze worden opgeslagen of gefactureerd. | Luidruchtige healthchecks of debugtelemetrie opslag en budget verspillen. |
| [Scrubregel](/docs/telemetry/drop-filters-and-scrub-rules) | Maskeert of hasht gevoelige velden in logs, traces of statistieken bij binnenkomst. | Je exact de sleutels of patronen kent, zoals tokens of e-mailadressen, die bij aankomst moeten worden verborgen. |
| [Logpijplijn](/docs/telemetry/log-pipelines) | Parset, verrijkt, hernoemt en hermapt logattributen met geordende processors. | Ruwe logregels gestructureerde velden, ernstniveaus of normalisatie nodig hebben. |
| [Scrub It](/docs/data-security/telemetry) | Automatische PII- en geheimendetectie van Data Security over telemetriestromen met beleid en bevindingen. | Je doorlopende ontdekking van gevoelige gegevens en compliance-maskering over alle telemetrie wilt. |

Drop-filters en scrubregels draaien bij inname vóór opslag; logpijplijnen vormen de rest om.

## Welke AI-functie moet ik gebruiken?

OneUptime bevat zes AI-mogelijkheden voor verschillende taken: vragen stellen, incidenten onderzoeken, operationele taken uitvoeren, code oplossen, externe agents koppelen en je eigen LLM's bewaken.

| Functie | Wat het doet | Gebruik het wanneer |
| --- | --- | --- |
| [Ask AI](/docs/ai/ask-ai) | Interactieve chat over de logs, statistieken, traces, incidenten en monitors van je project, met bronvermelding. | Je snelle antwoorden en vragen over je actuele operationele gegevens wilt. |
| [OneUptime AI](/docs/ai/ai-sre) | Onderzoekt nieuwe incidenten en waarschuwingen automatisch over de telemetrie en plaatst bevindingen op de tijdlijn. | Je automatische oorzaakanalyse wilt zodra iets alarmeert. |
| [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents) | Autonome agents die infrastructuurproblemen diagnosticeren en verhelpen met je runbooks en Runners. | Je begeleide of automatische operationele oplossingen op hosts en clusters wilt. |
| [Code](/docs/ai/ai-agent) | Koppelt aan je coderepository's, diagnosticeert bugs uit uitzonderingen of incidenten en opent pull requests. | Je wilt dat AI fouten terugvoert tot coderegels en oplossingen opstelt. |
| [MCP Server](/docs/ai/mcp-server) | Stelt OneUptime-tools via Model Context Protocol beschikbaar aan externe AI-clients zoals Claude, Cursor en VS Code. | Je eigen codeer- of beheerassistent OneUptime moet kunnen lezen en bedienen. |
| [AI / LLM Observability](/docs/telemetry/ai-llm-observability) | Bewaakt je eigen AI-toepassingen: modellatentie, tokenverbruik, kosten, prompts en fouten via OpenTelemetry. | Je LLM-functies bouwt en hun prestaties en kosten wilt volgen. |

De eerste vijf helpen je OneUptime te draaien; AI / LLM Observability bewaakt de AI-apps die je zelf bouwt.

## Cloud, App Platforms of Serverless?

Alle drie tonen wat er bij cloudproviders draait. Kies op basis van de abstractielaag waarop je workload draait.

| Weergave | Wat het volgt | Gebruik het wanneer |
| --- | --- | --- |
| [Cloud](/docs/telemetry/cloud-accounts) | Cloudaccounts (AWS, GCP, Azure), infrastructuurbronnen, IAM-houding en cloudkosten. | Je accountbreed overzicht wilt over VM's, buckets, netwerken en facturatie. |
| [App Platforms](/docs/telemetry/cloud-environments) | De beheerde platformen waarop apps draaien: Amazon ECS en Fargate, Elastic Beanstalk, App Runner, Google Cloud Run, App Engine, Azure Container Apps, Container Instances en App Service. | Je apps draaien op een PaaS waar builds, uitrollen en logs op het platform leven. |
| [Serverless](/docs/telemetry/serverless-functions) | Function-as-a-Service-workloads zoals AWS Lambda, Cloud Functions en Azure Functions. | Je aanroepen, koude starts, duur en fouten per functie volgt. |

Koppel een cloudaccount en Cloud toont wat erin staat, ook de functies. Een app op een beheerd platform verschijnt in App Platforms, en een functie in Serverless, zodra de eerste OpenTelemetry-gegevens ervan binnenkomen.

## Welk databaseproduct moet ik gebruiken?

Databases komen op vijf plekken in OneUptime voor omdat telemetrie, beschikbaarheid, querycontroles, datakwaliteit en beveiliging andere vragen beantwoorden.

| Product | Wat het controleert | Gebruik het wanneer |
| --- | --- | --- |
| [Databases](/docs/telemetry/databases) | Databasetelemetrie: querylatentie, trage queries, verbindingen, locks en doorvoer via OpenTelemetry. | Je diepe prestatie-observability wilt voor PostgreSQL, MySQL, MongoDB of Redis. |
| [Databasegezondheidsmonitor](/docs/monitor/database-health-monitor) | Controleert bereikbaarheid, replicatievertraging, poolverzadiging en enginestatus volgens schema. | Je waarschuwingen wilt zodra een database onbereikbaar of ongezond wordt. |
| [SQL-monitor](/docs/monitor/sql-monitor) | Voert een eigen SQL-query volgens schema uit en toetst rijen of waarden aan criteria. | Je bedrijfs- of beheerregels direct op queryresultaten wilt controleren. |
| [Data Observability](/docs/data-observability/index) | Volgt tabelactualiteit, volume, schemawijzigingen en afwijkingen in warehouses en pijplijnen. | Datateams moeten weten wanneer analysetabellen verouderen of stil stukgaan. |
| [Data Security](/docs/data-security/index) | Ontdekt gevoelige gegevens, bewaakt risicovolle toegangspatronen en handhaaft nalevingsbeleid op gegevensopslag. | Beveiligingsteams blootgestelde PII moeten vinden en databasetoegang moeten controleren. |

Begin met Databases voor prestaties, Databasegezondheidsmonitor voor uptime en Data Observability voor warehouse-actualiteit.

## Volgende stappen

:::cards
- [Woordenlijst](/docs/introduction/glossary): Elk woord dat OneUptime gebruikt, in een zin of twee.
- [Kernbegrippen](/docs/introduction/core-concepts): Hoe de onderdelen samenhangen, op één pagina.
- [Snelstart](/docs/introduction/quickstart): Een monitor, een oproep en een statuspagina in vijftien minuten.
:::

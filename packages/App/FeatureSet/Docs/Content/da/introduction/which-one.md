# Hvilken skal jeg bruge?

Nogle ting i OneUptime ligner hinanden. Denne side stiller hvert sæt op side om side med det, hver enkelt er beregnet til, så du vælger den rigtige første gang. Hver tabel kan ses på én skærm, og dens første kolonne åbner den side, der dækker det valg i detaljer.

:::cards
- [Hændelse, advarsel eller en anden slags problem?](#hændelse-advarsel-eller-en-anden-slags-problem): Hvad et problem bliver til i OneUptime.
- [Arbejdsgang, runbook, playbook eller AI-regel?](#arbejdsgang-runbook-playbook-eller-ai-regel): Hvad du skal automatisere med.
- [Monitorgruppe, tjeneste eller etiket?](#monitorgruppe-tjeneste-eller-etiket): Hvordan du grupperer det, du overvåger.
- [Sonde, agent, collector eller Runner?](#sonde-agent-collector-eller-runner): Hvad du skal installere, og den nøgle, hver af dem bruger.
- [Dashboard, offentligt dashboard eller statusside?](#dashboard-offentligt-dashboard-eller-statusside): Hvad du skal dele, og med hvem.
- [Server- / VM-monitor eller Værter?](#server-vm-monitor-eller-værter): To måder at overvåge en maskine på.
- [Webside, API, Syntetisk eller Real User Monitoring?](#webside-api-syntetisk-eller-real-user-monitoring): Sådan overvåger du det, brugerne rammer.
- [Drop-filter, rensningsregel, logpipeline eller Scrub It?](#drop-filter-rensningsregel-logpipeline-eller-scrub-it): Hvor du filtrerer, maskerer eller omformer telemetri.
- [Hvilken AI-funktion skal jeg bruge?](#hvilken-ai-funktion-skal-jeg-bruge): Alle AI-funktioner i OneUptime side om side.
- [Cloud, App Platforms eller Serverless?](#cloud-app-platforms-eller-serverless): Hvilken cloud-visning du skal åbne.
- [Hvilket databaseprodukt skal jeg bruge?](#hvilket-databaseprodukt-skal-jeg-bruge): Overvågning, sundhedstjek, SQL-kontroller, datakvalitet og sikkerhed.
:::

## Hændelse, advarsel eller en anden slags problem?

De fleste problemer er en hændelse eller en advarsel: vælg ud fra, hvem problemet rammer. De andre er poster, OneUptime fører for dig, og hver af dem kan føre til en hændelse eller en advarsel.

| Post | Hvad det er | Brug det, når |
| --- | --- | --- |
| [Hændelse](/docs/incidents/index) | Et problem, der rammer dine brugere. Den kan tilkalde den, der har vagt, og vises på dine statussider. | Kunderne opdager det nu eller snart: et nedbrud, en opbremsning, en betaling, der fejler. |
| [Advarsel](/docs/alerts/index) | Et problem for dit team. Den kan tilkalde den, der har vagt, men vises aldrig på en statusside. | Dit team bør handle, før brugerne opdager det: en disk, der er ved at blive fuld, et certifikat, der snart udløber. |
| [Episode](/docs/incidents/episodes) | En gruppe relaterede hændelser, eller relaterede advarsler, der håndteres som én. | Én årsag udløste mange hændelser eller advarsler. Grupperingsregler åbner episoder for dig. |
| [Undtagelse](/docs/telemetry/exceptions) | Hver forekomst af én fejl, din kode kaster, samlet og med dens stack trace. | Du vil rette en fejl. En undtagelsesmonitor kan oprette en advarsel eller en hændelse, når antallet af fejl stiger brat. |
| [AI-indsigt](/docs/ai/ai-sre#indsigter-proaktiv-detektion) | Et problem, OneUptime fandt i din telemetri, før noget tilkaldte nogen, for eksempel en spids i fejllogs. | Du vil have et tidligt varsel. En indsigt tilkalder aldrig nogen og åbner aldrig en hændelse: den venter i en indbakke. |
| [Sikkerhedssag](/docs/telemetry/security-cases) | Én trussel, der er værd at undersøge, med alle detektioner om den samme bruger, vært eller adresse samlet i den. | Dit sikkerhedsteam undersøger. **Erklær hændelse** på en sag åbner en hændelse, når brugere er ramt. |

En advarsel kan knyttes til den hændelse, den viste sig at være en del af, så du mister intet ved at starte med en advarsel.

## Arbejdsgang, runbook, playbook eller AI-regel?

Alle fire kan køre af sig selv. Vælg ud fra, hvad de handler på, og hvem der skrev trinene.

| Værktøj | Hvad det gør | Brug det, når |
| --- | --- | --- |
| [Arbejdsgang](/docs/workflows/index) | Blokke på et lærred, der kører, når deres trigger udløses: en hændelse oprettes, en tidsplan er nået, et andet værktøj kalder en URL. | Du vil forbinde OneUptime med andre værktøjer eller handle på dets poster uden at skrive kode. |
| [Runbook](/docs/runbooks/index) | Din responsprocedure som trin, fra manuelle tjeklister til scripts, HTTP-anmodninger og kubectl, kørt på en hændelse, en advarsel eller en vedligeholdelseshændelse. | De vagthavende skal følge de samme trin hver gang. Runbook-regler starter et runbook på de hændelser, der passer. |
| [Playbook](/docs/telemetry/security-cases#playbooks) | Trin, der reagerer på en sikkerhedssag: sikre beviserne, tilkalde den, der har vagt, suspendere en bruger. | Dit sikkerhedsteam reagerer på den samme slags trussel på samme måde hver gang. |
| [AI-regel](/docs/ai/ai-sre#hvilke-hændelser-der-undersøges-og-rettes) | Afgør, hvilke nye hændelser og advarsler OneUptime AI undersøger og retter, og om den spørger først. | OneUptime AI skal kun arbejde på nogle hændelser eller rette uden at spørge. Uden en regel undersøger den hver eneste. |

## Monitorgruppe, tjeneste eller etiket?

Alle tre samler ting, men for forskellige læsere. De fungerer også sammen: en tjenestes monitorer kan udgøre én monitorgruppe, og de kan alle bære den samme etiket.

| Valg | Hvad det er | Brug det, når |
| --- | --- | --- |
| [Monitorgruppe](/docs/monitor/monitor-groups) | Flere monitorer samlet i én status, den værste blandt dem, med sin egen oppetid. | Kunderne skal se én række på en statusside for noget, der består af flere monitorer, for eksempel Checkout. |
| [Tjeneste](/docs/telemetry/services) | En applikation, OneUptime fandt i din telemetri, med dens logs, traces, metrikker, hændelser og ejere på én side. | Du vil have alt om én applikation samlet ét sted. Den dukker op af sig selv ud fra sin `service.name`. |
| [Etiket](/docs/configuration/label-and-owner-rules) | Et mærke, du sætter på monitorer og de fleste andre poster. En post kan have mange. | Du vil filtrere lister, begrænse et teams tilladelser eller udvælge poster i regler. |

Monitorgrupper er slået fra fra start: slå dem til under **Projektindstillinger → Grundlæggende → Produkter**.

## Sonde, agent, collector eller Runner?

Det meste af OneUptime kræver ingen installation: installer kun noget for at nå det, OneUptime ikke kan se udefra. Hver enkelt forbinder ud med en nøgle af sin egen slags.

| Installation | Hvad den gør | Installer den, når | Nøgle, den bruger |
| --- | --- | --- | --- |
| [Brugerdefineret sonde](/docs/probe/custom-probe) | Kører dine monitorers tjek inde fra dit netværk. | Det, du tjekker, er bag din firewall. OneUptimes egne sonder tjekker det, der er offentligt. | Sit eget sonde-ID og sin egen nøgle |
| [Infrastrukturagent](/docs/monitor/server-monitor) | Rapporterer én maskines CPU, hukommelse, diske og processer til en ældre Server / VM-monitor. | Du vedligeholder en eksisterende Server / VM-monitor; brug Værter til nye servere. | Monitorens hemmelige nøgle |
| [OpenTelemetry Collector](/docs/telemetry/hosts) | Sender en maskines metrikker, logs og processer. **Tilføj vært** installerer den med én kommando. | Du vil have en maskine under **Værter** med dens telemetri. | En indtagelsesnøgle |
| [Kubernetes-agent](/docs/telemetry/kubernetes-agent) | Indsamler en klynges metrikker, begivenheder, logs og traces. Du installerer den med Helm. | Du kører Kubernetes. | En indtagelsesnøgle |
| [Runner](/docs/runbooks/agents) | Kører runbook-trin, for eksempel Bash, SSH og kubectl, inde i din infrastruktur. | Dine runbooks skal kunne nå dine egne værter og klynger. | Sit eget Runner-ID og sin egen nøgle |

### Indtagelsesnøgle eller API-nøgle?

| Nøgle | Hvad den lader dig gøre | Hvor du opretter den |
| --- | --- | --- |
| [Indtagelsesnøgle](/docs/telemetry/ingestion-keys) | Sende telemetri ind i projektet og intet andet. | **Projektindstillinger → Telemetri og APM → Indtagelsesnøgler** |
| [API-nøgle](/docs/permissions/index#api-nøgler) | Læse og ændre projektet via API'et, CLI'en, Terraform eller en AI-assistent med de tilladelser, du giver den. | **Projektindstillinger → Avanceret → API-nøgler** |

Ingen af dem virker i stedet for den anden.

## Dashboard, offentligt dashboard eller statusside?

Vælg ud fra, hvem der skal se det.

| Deling | Hvem ser det | Brug det, når |
| --- | --- | --- |
| [Dashboard](/docs/dashboards/index) | Personer, der logger ind i dit projekt. | Dit team holder øje med diagrammer og lister: en vagtskærm, et teams egen visning. |
| [Offentligt dashboard](/docs/dashboards/sharing) | Alle med linket, medmindre du tilføjer en adgangskode, begrænser det til bestemte IP-adresser eller hoster det på dit eget domæne. | Personer uden for projektet skal kunne se dine diagrammer, for eksempel en partner eller en skærm på væggen. |
| [Statusside](/docs/status-pages/index) | Dine kunder, offentligt, eller kun de private brugere, du lukker ind. | Kunderne vil vide, om dine tjenester virker, og have besked om hændelser og vedligeholdelse. |

En statusside taler i hændelser og i de navne, du giver dine monitorer; et dashboard viser tallene bag dem.

## Server- / VM-monitor eller Værter?

Brug Værter til alle nye Linux-, Windows- og macOS-servere. Server- / VM-monitorer er ældre: eksisterende fortsætter med at virke, og Opret monitor tilbyder dem ikke længere.

| Valg | Hvad det giver dig | Brug det når |
| --- | --- | --- |
| [Server- / VM-monitor](/docs/monitor/server-monitor) | Ældre monitor fødet af infrastrukturagenten med kriterier, der opretter advarsler eller hændelser for CPU, hukommelse, disk eller processer. | Du allerede har Server- / VM-monitorer kørende og vil beholde dem som de er. |
| [Værter](/docs/telemetry/hosts) | Anbefalet til alle nye servere: OpenTelemetry Collector styret via OpAMP med metrikker, logfiler, processer, værtsmonitorer og koblinger til tjenester og spor. | Du tilføjer en ny server eller VM eller vil have flådeomfattende infrastrukturobservabilitet og fjernkonfiguration. |

En Server- / VM-monitor bruger monitorens hemmelige nøgle; Værter bruger en indtagelsesnøgle.

## Webside, API, Syntetisk eller Real User Monitoring?

De tre første kører kontroller fra sonder efter en tidsplan. Den fjerde måler, hvad rigtige browsere og mobilapps faktisk oplever.

| Valg | Sådan kontrollerer den | Brug det når |
| --- | --- | --- |
| [Webside-monitor](/docs/monitor/website-monitor) | Indlæser en URL fra en sonde og kontrollerer HTTP-status, svartid, headere og sidetekst. | Du vil have hurtige oppetidskontroller for en webside eller webshop. |
| [API-monitor](/docs/monitor/api-monitor) | Sender en HTTP-forespørgsel med egen metode, headere og brødtekst og kontrollerer JSON-felter, status og latenstid. | Du vil verificere REST-, GraphQL- eller webhook-slutpunkter. |
| [Syntetisk monitor](/docs/monitor/synthetic-monitor) | Kører et Playwright-script i en ægte hovedløs browser gennem flertrinsforløb som login og betaling. | Du har brug for at teste interaktive brugerrejser, JavaScript-rendering eller skærmbilleder. |
| [Real User Monitoring](/docs/rum/index) | Indsamler sideindlæsninger, Core Web Vitals, netværkskald og frontend-fejl fra rigtige besøg. | Du vil se, hvordan rigtige brugere oplever din app på tværs af enheder og regioner. |

Brug sonder til at opdage nedbrud selv uden trafik, og Real User Monitoring til at se rigtige brugeres oplevelse.

## Drop-filter, rensningsregel, logpipeline eller Scrub It?

Alle fire styrer, hvad der gemmes i din telemetri. Vælg efter, om du vil kassere data, maskere felter, omforme logfiler eller køre automatisk PII-beskyttelse.

| Værktøj | Hvad det gør | Brug det når |
| --- | --- | --- |
| [Drop-filter](/docs/telemetry/drop-filters-and-scrub-rules) | Kasserer matchende logfiler, metrikker eller spor ved indlæsning, før de gemmes eller faktureres. | Støjende sundhedstjek eller fejlfindingsdata spilder lagerplads og budget. |
| [Rensningsregel](/docs/telemetry/drop-filters-and-scrub-rules) | Maskerer eller hasher følsomme felter i logfiler, spor eller metrikker ved indlæsning. | Du kender de præcise nøgler eller mønstre, som tokens eller e-mails, der skal skjules ved modtagelse. |
| [Logpipeline](/docs/telemetry/log-pipelines) | Parser, beriger, omdøber og kortlægger logattributter med ordnede processorer. | Rå loglinjer skal have strukturerede felter, alvorlighedsgrad eller normalisering. |
| [Scrub It](/docs/data-security/telemetry) | Datasikkerheds automatiske opdagelse af PII og hemmeligheder i telemetristrømme med politikstyring og fund. | Du vil have løbende opdagelse af følsomme data og compliance-maskering på tværs af al telemetri. |

Drop-filtre og rensningsregler kører ved indlæsning før lagring; logpipelines omformer resten.

## Hvilken AI-funktion skal jeg bruge?

OneUptime har seks AI-funktioner til forskellige opgaver: stille spørgsmål, undersøge hændelser, køre driftsopgaver, rette kode, koble eksterne agenter på og overvåge dine egne LLM'er.

| Funktion | Hvad den gør | Brug den når |
| --- | --- | --- |
| [Ask AI](/docs/ai/ask-ai) | Interaktiv chat over dit projekts logfiler, metrikker, spor, hændelser og monitorer med kildehenvisninger. | Du vil have hurtige svar og forespørgsler på dine aktuelle driftsdata. |
| [OneUptime AI](/docs/ai/ai-sre) | Undersøger nye hændelser og advarsler automatisk på tværs af telemetri og skriver fund på tidslinjen. | Du vil have automatisk årsagsanalyse, hver gang noget alarmerer. |
| [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents) | Autonome agenter, der diagnosticerer og udbedrer infrastrukturproblemer med dine runbooks og Runners. | Du vil have vejledte eller automatiske driftsrettelser på værter og klynger. |
| [Code](/docs/ai/ai-agent) | Forbinder til dine koderepositorier, diagnosticerer fejl fra undtagelser eller hændelser og åbner pull requests. | Du vil have AI til at spore fejl til kodelinjer og udarbejde rettelser. |
| [MCP Server](/docs/ai/mcp-server) | Eksponerer OneUptime-værktøjer via Model Context Protocol til eksterne AI-klienter som Claude, Cursor og VS Code. | Du vil lade din egen kode- eller driftsassistent læse og handle i OneUptime. |
| [AI / LLM Observability](/docs/telemetry/ai-llm-observability) | Overvåger dine egne AI-applikationer: modellatenstid, tokenforbrug, omkostninger, prompts og fejl via OpenTelemetry. | Du bygger LLM-funktioner og vil overvåge ydeevne og forbrug. |

De første fem hjælper dig med at drive OneUptime; AI / LLM Observability overvåger de AI-apps, du selv bygger.

## Cloud, App Platforms eller Serverless?

Alle tre viser, hvad du kører hos cloud-udbydere. Vælg efter det abstraktionslag, din arbejdsbelastning kører på.

| Visning | Hvad den sporer | Brug den når |
| --- | --- | --- |
| [Cloud](/docs/telemetry/cloud-accounts) | Cloud-udbyderkonti (AWS, GCP, Azure), infrastrukturressourcer, IAM-status og cloud-udgifter. | Du vil have kontooverblik over VM'er, buckets, netværk og fakturering. |
| [App Platforms](/docs/telemetry/cloud-environments) | De administrerede platforme, dine apps kører på: Amazon ECS og Fargate, Elastic Beanstalk, App Runner, Google Cloud Run, App Engine, Azure Container Apps, Container Instances og App Service. | Dine apps kører på en PaaS, hvor builds, udrulninger og logfiler bor på platformen. |
| [Serverless](/docs/telemetry/serverless-functions) | Function-as-a-Service-arbejdsbelastninger som AWS Lambda, Cloud Functions og Azure Functions. | Du sporer kald, kolde starter, varighed og fejl pr. funktion. |

Forbind en cloud-konto, så viser Cloud, hvad der er i den, også funktionerne. En app på en administreret platform dukker op i App Platforms, og en funktion i Serverless, når dens første OpenTelemetry-data kommer.

## Hvilket databaseprodukt skal jeg bruge?

Databaser optræder fem steder i OneUptime, fordi telemetri, oppetidskontrol, forespørgselskontrol, datakvalitet og sikkerhed besvarer forskellige spørgsmål.

| Produkt | Hvad det kontrollerer | Brug det når |
| --- | --- | --- |
| [Databases](/docs/telemetry/databases) | Databasetelemetri: forespørgselslatens, langsomme forespørgsler, forbindelser, låse og gennemstrømning via OpenTelemetry. | Du vil have dyb ydelsesovervågning af PostgreSQL, MySQL, MongoDB eller Redis. |
| [Database Health monitor](/docs/monitor/database-health-monitor) | Kontrollerer forbindelse, replikeringsforsinkelse, pool-mætning og motorsundhed efter tidsplan. | Du vil have advarsler, når en database bliver utilgængelig eller usund. |
| [SQL monitor](/docs/monitor/sql-monitor) | Kører en brugerdefineret SQL-forespørgsel efter tidsplan og tjekker rækker eller værdier mod kriterier. | Du vil verificere forretnings- eller driftsregler direkte ud fra forespørgselsresultater. |
| [Data Observability](/docs/data-observability/index) | Sporer tabelfriskhed, volumen, skemaændringer og afvigelser i data warehouses og pipelines. | Datateams skal vide, når analytiske tabeller bliver forældede eller fejler stille. |
| [Data Security](/docs/data-security/index) | Finder følsomme data, overvåger risikable adgangsmønstre og håndhæver compliance-politikker i datalagre. | Sikkerhedsteams skal finde eksponeret PII og revidere databaseadgang. |

Begynd med Databases til ydeevne, Database Health monitor til oppetid og Data Observability til friskhed i data warehouses.

## Næste trin

:::cards
- [Ordliste](/docs/introduction/glossary): Hvert ord, OneUptime bruger, forklaret med en sætning eller to.
- [Grundbegreber](/docs/introduction/core-concepts): Hvordan delene hænger sammen, på én side.
- [Hurtigstart](/docs/introduction/quickstart): En monitor, et tilkald og en statusside på femten minutter.
:::

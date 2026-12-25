# Hvilken skal jeg bruke?

Noen ting i OneUptime ligner på hverandre. Denne siden stiller hvert sett opp side om side, med hva hver av dem er til, slik at du velger riktig første gang. Hver tabell får plass på én skjerm, og den første kolonnen åpner siden som dekker det valget i detalj.

:::cards
- [Hendelse, varsel eller en annen type problem?](#hendelse-varsel-eller-en-annen-type-problem): Hva et problem blir til i OneUptime.
- [Arbeidsflyt, runbook, playbook eller AI-regel?](#arbeidsflyt-runbook-playbook-eller-ai-regel): Hva du skal automatisere med.
- [Monitorgruppe, tjeneste eller etikett?](#monitorgruppe-tjeneste-eller-etikett): Hvordan du grupperer det du overvåker.
- [Sonde, agent, collector eller Runner?](#sonde-agent-collector-eller-runner): Hva du skal installere, og nøkkelen hver av dem bruker.
- [Dashbord, offentlig dashbord eller statusside?](#dashbord-offentlig-dashbord-eller-statusside): Hva du skal dele, og med hvem.
- [Server- / VM-monitor eller Verter?](#server-vm-monitor-eller-verter): To måter å overvåke en maskin på.
- [Nettside, API, Syntetisk eller Real User Monitoring?](#nettside-api-syntetisk-eller-real-user-monitoring): Hvordan du overvåker det brukerne møter.
- [Droppfilter, skrubberegel, loggpipeline eller Scrub It?](#droppfilter-skrubberegel-loggpipeline-eller-scrub-it): Hvor du filtrerer, maskerer eller omformer telemetri.
- [Hvilken AI-funksjon bør jeg bruke?](#hvilken-ai-funksjon-bør-jeg-bruke): Alle AI-muligheter i OneUptime side om side.
- [Cloud, App Platforms eller Serverless?](#cloud-app-platforms-eller-serverless): Hvilken skyvisning du bør åpne.
- [Hvilket databaseprodukt bør jeg bruke?](#hvilket-databaseprodukt-bør-jeg-bruke): Observerbarhet, helsesjekker, SQL-kontroller, datakvalitet og sikkerhet.
:::

## Hendelse, varsel eller en annen type problem?

De fleste problemer er en hendelse eller et varsel: velg ut fra hvem problemet rammer. De andre er poster OneUptime fører for deg, og hver av dem kan føre til en hendelse eller et varsel.

| Post | Hva det er | Bruk det når |
| --- | --- | --- |
| [Hendelse](/docs/incidents/index) | Et problem som rammer brukerne dine. Den kan tilkalle den som har vakt, og vises på statussidene dine. | Kundene merker det nå eller snart: et brudd, en treghet, en betaling som feiler. |
| [Varsel](/docs/alerts/index) | Et problem for teamet ditt. Det kan tilkalle den som har vakt, men vises aldri på en statusside. | Teamet ditt bør handle før brukerne merker det: en disk som holder på å bli full, et sertifikat som snart utløper. |
| [Episode](/docs/incidents/episodes) | En gruppe relaterte hendelser, eller relaterte varsler, som håndteres som én. | Én årsak utløste mange hendelser eller varsler. Grupperingsregler åpner episoder for deg. |
| [Unntak](/docs/telemetry/exceptions) | Hver forekomst av én feil koden din kaster, samlet, med stakksporet. | Du vil rette en feil. En unntaksmonitor kan opprette et varsel eller en hendelse når feilene skyter i været. |
| [KI-innsikt](/docs/ai/ai-sre#innsikt-proaktiv-oppdagelse) | Et problem OneUptime fant i telemetrien din før noe tilkalte noen, for eksempel en topp i feillogger. | Du vil ha tidlige signaler. En innsikt tilkaller aldri noen og åpner aldri en hendelse: den venter i en innboks. |
| [Sikkerhetssak](/docs/telemetry/security-cases) | Én trussel som er verdt å undersøke, med alle deteksjoner om samme bruker, vert eller adresse samlet i den. | Sikkerhetsteamet ditt undersøker. **Erklær hendelse** på en sak åpner en hendelse når brukere er berørt. |

Et varsel kan kobles til hendelsen det viste seg å være en del av, så du mister ingenting på å starte med et varsel.

## Arbeidsflyt, runbook, playbook eller AI-regel?

Alle fire kan kjøre av seg selv. Velg ut fra hva de handler på, og hvem som skrev trinnene.

| Verktøy | Hva det gjør | Bruk det når |
| --- | --- | --- |
| [Arbeidsflyt](/docs/workflows/index) | Blokker på et lerret som kjører når triggeren utløses: en hendelse opprettes, en tidsplan forfaller, et annet verktøy kaller en URL. | Du vil koble OneUptime til andre verktøy, eller handle på postene, uten å skrive kode. |
| [Runbook](/docs/runbooks/index) | Responsprosedyren din som trinn, fra manuelle sjekklister til skript, HTTP-forespørsler og kubectl, kjørt på en hendelse, et varsel eller en vedlikeholdshendelse. | De som håndterer hendelser, skal følge de samme trinnene hver gang. Runbook-regler starter et runbook på hendelsene som treffer. |
| [Playbook](/docs/telemetry/security-cases#playbooks) | Trinn som reagerer på en sikkerhetssak: sikre bevisene, tilkalle den som har vakt, suspendere en bruker. | Sikkerhetsteamet ditt reagerer på samme type trussel på samme måte hver gang. |
| [AI-regel](/docs/ai/ai-sre#hvilke-hendelser-som-undersøkes-og-rettes) | Avgjør hvilke nye hendelser og varsler OneUptime AI undersøker og retter, og om den spør først. | OneUptime AI skal bare jobbe med noen hendelser, eller rette uten å spørre. Uten en regel undersøker den hver eneste en. |

## Monitorgruppe, tjeneste eller etikett?

Alle tre samler ting, men for ulike lesere. De virker også sammen: monitorene til en tjeneste kan utgjøre én monitorgruppe, og alle kan ha samme etikett.

| Valg | Hva det er | Bruk det når |
| --- | --- | --- |
| [Monitorgruppe](/docs/monitor/monitor-groups) | Flere monitorer samlet i én status, den verste blant dem, med egen oppetid. | Kundene skal se én rad på en statusside for noe som består av flere monitorer, for eksempel Checkout. |
| [Tjeneste](/docs/telemetry/services) | En applikasjon OneUptime fant i telemetrien din, med logger, spor, målinger, hendelser og eiere på én side. | Du vil ha alt om én applikasjon på ett sted. Den dukker opp av seg selv ut fra `service.name`. |
| [Etikett](/docs/configuration/label-and-owner-rules) | Et merke du setter på monitorer og de fleste andre poster. En post kan ha mange. | Du vil filtrere lister, begrense et teams tillatelser eller plukke ut poster i regler. |

Monitorgrupper er slått av fra start: slå dem på under **Prosjektinnstillinger → Grunnleggende → Produkter**.

## Sonde, agent, collector eller Runner?

Det meste av OneUptime trenger ingen installasjon: installer noe bare for å nå det OneUptime ikke kan se utenfra. Hver av dem kobler seg ut, med en nøkkel av sin egen type.

| Installasjon | Hva den gjør | Installer den når | Nøkkelen den bruker |
| --- | --- | --- | --- |
| [Egendefinert sonde](/docs/probe/custom-probe) | Kjører monitorenes sjekker fra innsiden av nettverket ditt. | Det du sjekker, er bak brannmuren din. OneUptimes egne sonder sjekker det som er offentlig. | Egen sonde-ID og nøkkel |
| [Infrastrukturagent](/docs/monitor/server-monitor) | Rapporterer én maskins CPU, minne, disker og prosesser til en eldre Server / VM-monitor. | Du vedlikeholder en eksisterende Server / VM-monitor; bruk Verter for nye servere. | Monitorens hemmelige nøkkel |
| [OpenTelemetry Collector](/docs/telemetry/hosts) | Sender en maskins målinger, logger og prosesser. **Legg til vert** installerer den med én kommando. | Du vil ha en maskin under **Verter**, med telemetrien dens. | En inntaksnøkkel |
| [Kubernetes-agent](/docs/telemetry/kubernetes-agent) | Samler inn en klynges målinger, hendelser, logger og spor. Du installerer den med Helm. | Du kjører Kubernetes. | En inntaksnøkkel |
| [Runner](/docs/runbooks/agents) | Kjører runbook-trinn, for eksempel Bash, SSH og kubectl, inne i infrastrukturen din. | Runbookene dine må nå dine egne verter og klynger. | Egen Runner-ID og nøkkel |

### Inntaksnøkkel eller API-nøkkel?

| Nøkkel | Hva den lar deg gjøre | Hvor du oppretter den |
| --- | --- | --- |
| [Inntaksnøkkel](/docs/telemetry/ingestion-keys) | Sende telemetri inn i prosjektet, og ingenting annet. | **Prosjektinnstillinger → Telemetri og APM → Inntaksnøkler** |
| [API-nøkkel](/docs/permissions/index#api-nøkler) | Lese og endre prosjektet gjennom API-et, CLI-en, Terraform eller en AI-assistent, med tillatelsene du gir den. | **Prosjektinnstillinger → Avansert → API-nøkler** |

Ingen av dem virker i stedet for den andre.

## Dashbord, offentlig dashbord eller statusside?

Velg ut fra hvem som skal se det.

| Deling | Hvem ser det | Bruk det når |
| --- | --- | --- |
| [Dashbord](/docs/dashboards/index) | Folk som logger inn i prosjektet ditt. | Teamet ditt følger med på diagrammer og lister: en vaktskjerm, et teams egen visning. |
| [Offentlig dashbord](/docs/dashboards/sharing) | Alle med lenken, med mindre du legger til et passord, begrenser det til bestemte IP-adresser eller legger det på ditt eget domene. | Folk utenfor prosjektet skal se diagrammene dine, for eksempel en partner eller en skjerm på veggen. |
| [Statusside](/docs/status-pages/index) | Kundene dine, offentlig, eller bare de private brukerne du slipper inn. | Kundene vil vite om tjenestene dine virker, og få beskjed om hendelser og vedlikehold. |

En statusside snakker i hendelser og i navnene du gir monitorene dine; et dashbord viser tallene bak dem.

## Server- / VM-monitor eller Verter?

Bruk Verter for alle nye Linux-, Windows- og macOS-servere. Server- / VM-monitorer er eldre: eksisterende fortsetter å fungere, og Opprett monitor tilbyr dem ikke lenger.

| Valg | Hva det gir deg | Bruk det når |
| --- | --- | --- |
| [Server- / VM-monitor](/docs/monitor/server-monitor) | Eldre monitor matet av infrastrukturagenten, med kriterier som oppretter varsler eller hendelser for CPU, minne, disk eller prosesser. | Du allerede har Server- / VM-monitorer kjørende og vil beholde dem som de er. |
| [Verter](/docs/telemetry/hosts) | Anbefalt for alle nye servere: OpenTelemetry Collector administrert via OpAMP, med målinger, logger, prosesser, vertsmonitorer og koblinger til tjenester og spor. | Du legger til en ny server eller VM, eller vil ha flåteomfattende infrastrukturobserverbarhet med fjernkonfigurasjon. |

En Server- / VM-monitor bruker monitorens hemmelige nøkkel; Verter bruker en inntaksnøkkel.

## Nettside, API, Syntetisk eller Real User Monitoring?

De tre første kjører planlagte kontroller fra sonder. Den fjerde måler hva ekte nettlesere og mobilapper faktisk opplever.

| Valg | Hvordan den sjekker | Bruk det når |
| --- | --- | --- |
| [Nettsidemonitor](/docs/monitor/website-monitor) | Laster en URL fra en sonde og sjekker HTTP-status, responstid, headere og sidetekst. | Du vil ha raske oppetidssjekker for en nettside eller nettbutikk. |
| [API-monitor](/docs/monitor/api-monitor) | Sender en HTTP-forespørsel med egen metode, headere og kropp, og vurderer JSON-felt, status og forsinkelse. | Du vil verifisere REST-, GraphQL- eller webhook-endepunkter. |
| [Syntetisk monitor](/docs/monitor/synthetic-monitor) | Kjører et Playwright-skript i en ekte hodeløs nettleser gjennom flertrinnsflyter som innlogging og betaling. | Du må teste interaktive brukerreiser, JavaScript-rendring eller skjermbilder. |
| [Real User Monitoring](/docs/rum/index) | Samler sideinnlastinger, Core Web Vitals, nettverkskall og frontendfeil fra ekte brukerøkter. | Du vil se hvordan ekte brukere opplever appen din på tvers av enheter og regioner. |

Bruk sonder for å fange nedetid selv uten trafikk, og Real User Monitoring for å se opplevelsen til ekte brukere.

## Droppfilter, skrubberegel, loggpipeline eller Scrub It?

Alle fire styrer hva som lagres i telemetrien din. Velg etter om du vil forkaste data, maskere felt, omforme logger eller kjøre automatisk PII-beskyttelse.

| Verktøy | Hva det gjør | Bruk det når |
| --- | --- | --- |
| [Droppfilter](/docs/telemetry/drop-filters-and-scrub-rules) | Forkaster matchende logger, målinger eller spor ved inntak før de lagres eller faktureres. | Støyende helsesjekker eller feilsøkingstelemetri kaster bort lagring og budsjett. |
| [Skrubberegel](/docs/telemetry/drop-filters-and-scrub-rules) | Maskerer eller hasher sensitive felt i logger, spor eller målinger ved inntak. | Du kjenner de eksakte nøklene eller mønstrene, som tokens eller e-poster, som skal skjules ved ankomst. |
| [Loggpipeline](/docs/telemetry/log-pipelines) | Parser, beriker, gir nytt navn til og kartlegger loggattributter med ordnede prosessorer. | Rå logglinjer trenger strukturerte felt, alvorlighetsgrad eller normalisering. |
| [Scrub It](/docs/data-security/telemetry) | Datasikkerhets automatiske oppdagelse av PII og hemmeligheter i telemetristrømmer med policykontroll og funn. | Du vil ha løpende oppdagelse av sensitive data og etterlevelsesmaskering i all telemetri. |

Droppfiltre og skrubberegler kjører ved inntak før lagring; loggpipelines former resten.

## Hvilken AI-funksjon bør jeg bruke?

OneUptime har seks AI-funksjoner for ulike oppgaver: stille spørsmål, undersøke hendelser, kjøre driftsoppgaver, rette kode, koble eksterne agenter og overvåke dine egne LLM-er.

| Funksjon | Hva den gjør | Bruk den når |
| --- | --- | --- |
| [Ask AI](/docs/ai/ask-ai) | Interaktiv chat over prosjektets logger, målinger, spor, hendelser og monitorer med kildehenvisninger. | Du vil ha raske svar og spørringer over live driftsdata. |
| [OneUptime AI](/docs/ai/ai-sre) | Undersøker nye hendelser og varsler automatisk i telemetrien og legger funn på tidslinjen. | Du vil ha automatisk rotårsaksanalyse hver gang noe varsler. |
| [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents) | Autonome agenter som diagnostiserer og løser infrastrukturproblemer med dine runbooks og Runners. | Du vil ha veiledede eller automatiske driftsrettelser på verter og klynger. |
| [Code](/docs/ai/ai-agent) | Kobler til koderepositoriene dine, diagnostiserer feil fra unntak eller hendelser og åpner pull requests. | Du vil at AI skal spore feil til kodelinjer og foreslå rettelser. |
| [MCP Server](/docs/ai/mcp-server) | Eksponerer OneUptime-verktøy via Model Context Protocol til eksterne AI-klienter som Claude, Cursor og VS Code. | Du vil at din egen kode- eller driftsassistent skal lese og handle i OneUptime. |
| [AI / LLM Observability](/docs/telemetry/ai-llm-observability) | Overvåker dine egne AI-apper: modellforsinkelse, tokenbruk, kostnad, prompter og feil via OpenTelemetry. | Du bygger LLM-funksjoner og vil følge ytelse og kostnad. |

De fem første hjelper deg å drive OneUptime; AI / LLM Observability overvåker AI-appene du selv bygger.

## Cloud, App Platforms eller Serverless?

Alle tre viser hva du kjører hos skyleverandører. Velg etter abstraksjonslaget arbeidsmengden din kjører på.

| Visning | Hva den sporer | Bruk den når |
| --- | --- | --- |
| [Cloud](/docs/telemetry/cloud-accounts) | Skykontoer (AWS, GCP, Azure), infrastrukturressurser, IAM-status og skykostnader. | Du vil ha kontooversikt over VM-er, bøtter, nettverk og fakturering. |
| [App Platforms](/docs/telemetry/cloud-environments) | De administrerte plattformene appene dine kjører på: Amazon ECS og Fargate, Elastic Beanstalk, App Runner, Google Cloud Run, App Engine, Azure Container Apps, Container Instances og App Service. | Appene dine kjører på en PaaS der bygg, utrullinger og logger bor på plattformen. |
| [Serverless](/docs/telemetry/serverless-functions) | Function-as-a-Service-arbeidsmengder som AWS Lambda, Cloud Functions og Azure Functions. | Du sporer kall, kalde starter, varighet og feil per funksjon. |

Koble til en skykonto, så viser Cloud hva som er i den, også funksjonene. En app på en administrert plattform dukker opp i App Platforms, og en funksjon i Serverless, når de første OpenTelemetry-dataene kommer.

## Hvilket databaseprodukt bør jeg bruke?

Databaser vises fem steder i OneUptime fordi telemetri, oppetidssjekker, spørringskontroller, datakvalitet og sikkerhet svarer på ulike spørsmål.

| Produkt | Hva det sjekker | Bruk det når |
| --- | --- | --- |
| [Databases](/docs/telemetry/databases) | Databasetelemetri: spørringsforsinkelse, trege spørringer, tilkoblinger, låser og gjennomstrømning via OpenTelemetry. | Du vil ha dyp ytelsesobserverbarhet for PostgreSQL, MySQL, MongoDB eller Redis. |
| [Databasehelsemonitor](/docs/monitor/database-health-monitor) | Sjekker tilgjengelighet, replikeringsforsinkelse, pool-metning og motorhelse etter tidsplan. | Du vil ha varsler når en database blir utilgjengelig eller usunn. |
| [SQL-monitor](/docs/monitor/sql-monitor) | Kjører en egen SQL-spørring etter tidsplan og sjekker rader eller verdier mot kriterier. | Du vil verifisere forretnings- eller driftsregler direkte fra spørringsresultater. |
| [Data Observability](/docs/data-observability/index) | Sporer tabellferskhet, volum, skjemaendringer og avvik i datavarehus og pipelines. | Datateam må vite når analytiske tabeller blir utdaterte eller feiler stille. |
| [Data Security](/docs/data-security/index) | Oppdager sensitive data, overvåker risikable tilgangsmønstre og håndhever etterlevelsesregler på datalagre. | Sikkerhetsteam må finne eksponert PII og revidere databasetilgang. |

Begynn med Databases for ytelse, Databasehelsemonitor for oppetid og Data Observability for ferskhet i datavarehus.

## Neste steg

:::cards
- [Ordliste](/docs/introduction/glossary): Hvert ord OneUptime bruker, forklart med en setning eller to.
- [Grunnbegreper](/docs/introduction/core-concepts): Hvordan delene henger sammen, på én side.
- [Hurtigstart](/docs/introduction/quickstart): En monitor, en tilkalling og en statusside på femten minutter.
:::

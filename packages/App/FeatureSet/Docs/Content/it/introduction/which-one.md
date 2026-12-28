# Quale usare?

Alcune cose in OneUptime si somigliano. Questa pagina mette ogni gruppo fianco a fianco, con lo scopo di ciascun elemento, così scegli quello giusto al primo colpo. Ogni tabella sta in una schermata, e la sua prima colonna apre la pagina che tratta quella scelta per esteso.

:::cards
- [Incidente, avviso o un altro tipo di problema?](#incidente-avviso-o-un-altro-tipo-di-problema): Cosa diventa un problema in OneUptime.
- [Flussi di lavoro, runbook, playbook o regola IA?](#flussi-di-lavoro-runbook-playbook-o-regola-ia): Con cosa automatizzare.
- [Gruppo di monitor, servizio o etichetta?](#gruppo-di-monitor-servizio-o-etichetta): Come raggruppare ciò che monitori.
- [Sonda, agente, collector o Runner?](#sonda-agente-collector-o-runner): Cosa installare, e la chiave che usa ciascuno.
- [Dashboard, dashboard pubblica o pagina di stato?](#dashboard-dashboard-pubblica-o-pagina-di-stato): Cosa condividere, e con chi.
- [Monitor Server / VM o Host?](#monitor-server-vm-o-host): Due modi per osservare una macchina.
- [Monitor Sito Web, API, Sintetico o Real User Monitoring?](#monitor-sito-web-api-sintetico-o-real-user-monitoring): Come monitorare ciò che raggiungono gli utenti.
- [Filtro di scarto, regola di oscuramento, pipeline di log o Scrub It?](#filtro-di-scarto-regola-di-oscuramento-pipeline-di-log-o-scrub-it): Dove filtrare, mascherare o trasformare la telemetria.
- [Quale funzione IA devo usare?](#quale-funzione-ia-devo-usare): Tutte le capacità IA di OneUptime affiancate.
- [Cloud, App Platforms o Serverless?](#cloud-app-platforms-o-serverless): Quale vista cloud aprire.
- [Quale prodotto per database devo usare?](#quale-prodotto-per-database-devo-usare): Osservabilità, controlli di salute, asserzioni SQL, qualità dei dati e sicurezza.
:::

## Incidente, avviso o un altro tipo di problema?

La maggior parte dei problemi è un incidente o un avviso: scegli in base a chi viene colpito dal problema. Gli altri sono record che OneUptime tiene per te, e ognuno di essi può portare a un incidente o a un avviso.

| Record | Cos'è | Usalo quando |
| --- | --- | --- |
| [Incidente](/docs/incidents/index) | Un problema che riguarda i tuoi utenti. Può avvisare chi è reperibile e comparire sulle tue pagine di stato. | I clienti se ne accorgono, o se ne accorgeranno presto: un'interruzione, un rallentamento, un checkout che non va a buon fine. |
| [Avviso](/docs/alerts/index) | Un problema per il tuo team. Può avvisare chi è reperibile, ma non compare mai su una pagina di stato. | Il tuo team deve intervenire prima che gli utenti se ne accorgano: un disco che si sta riempiendo, un certificato in scadenza. |
| [Episodio](/docs/incidents/episodes) | Un gruppo di incidenti correlati, o di avvisi correlati, gestiti come uno solo. | Una sola causa ha generato molti incidenti o avvisi. Le regole di raggruppamento aprono gli episodi per te. |
| [Eccezione](/docs/telemetry/exceptions) | Tutte le occorrenze di uno stesso errore sollevato dal tuo codice, raggruppate, con il loro stack trace. | Vuoi correggere un bug. Un monitor delle eccezioni può generare un avviso o un incidente quando gli errori aumentano di colpo. |
| [Insight IA](/docs/ai/ai-sre#insight-rilevamento-proattivo) | Un problema che OneUptime ha trovato nella tua telemetria prima che scattasse qualsiasi avviso, come un picco di log di errore. | Vuoi segnali precoci. Un insight non avvisa mai nessuno e non apre mai un incidente: attende in una casella. |
| [Caso di sicurezza](/docs/telemetry/security-cases) | Una minaccia che vale la pena esaminare, con tutti i rilevamenti sullo stesso utente, host o indirizzo. | Il tuo team di sicurezza indaga. **Dichiara incidente** su un caso apre un incidente quando gli utenti sono colpiti. |

Un avviso può essere collegato all'incidente di cui si è rivelato parte, quindi iniziare con un avviso non fa perdere nulla.

## Flussi di lavoro, runbook, playbook o regola IA?

Tutti e quattro possono eseguirsi da soli. Scegli in base a ciò su cui agiscono e a chi ha scritto i passaggi.

| Strumento | Cosa fa | Usalo quando |
| --- | --- | --- |
| [Workflow](/docs/workflows/index) | Blocchi su una tela che vengono eseguiti quando scatta il loro trigger: viene creato un incidente, arriva l'ora di una pianificazione, un altro strumento chiama un URL. | Vuoi collegare OneUptime ad altri strumenti, o agire sui suoi record, senza scrivere codice. |
| [Runbook](/docs/runbooks/index) | La tua procedura di risposta sotto forma di passaggi, dalle checklist manuali agli script, alle richieste HTTP e a kubectl, eseguita su un incidente, un avviso o un evento di manutenzione. | Chi risponde deve seguire gli stessi passaggi ogni volta. Le regole di runbook avviano un runbook sugli incidenti che corrispondono. |
| [Playbook](/docs/telemetry/security-cases#playbook) | Passaggi che rispondono a un caso di sicurezza: conservare le prove, avvisare chi è reperibile, sospendere un utente. | Il tuo team di sicurezza risponde allo stesso tipo di minaccia sempre allo stesso modo. |
| [Regola IA](/docs/ai/ai-sre#quali-incidenti-vengono-indagati-e-corretti) | Decide quali nuovi incidenti e avvisi OneUptime AI indaga e risolve, e se chiede prima. | OneUptime AI deve lavorare solo su alcuni incidenti, o risolvere senza chiedere. Senza alcuna regola, li indaga tutti. |

## Gruppo di monitor, servizio o etichetta?

Tutti e tre riuniscono le cose, per lettori diversi. Funzionano anche insieme: i monitor di un servizio possono formare un gruppo di monitor, e tutti possono portare la stessa etichetta.

| Scelta | Cos'è | Usalo quando |
| --- | --- | --- |
| [Gruppo di monitor](/docs/monitor/monitor-groups) | Più monitor riuniti in un unico stato, il peggiore tra loro, con una propria disponibilità. | I clienti devono vedere una sola riga su una pagina di stato per qualcosa composto da più monitor, come Checkout. |
| [Servizio](/docs/telemetry/services) | Un'applicazione che OneUptime ha trovato nella tua telemetria, con i suoi log, tracce, metriche, incidenti e proprietari su un'unica pagina. | Vuoi tutto ciò che riguarda un'applicazione in un solo posto. Compare da sola a partire dal suo `service.name`. |
| [Etichetta](/docs/configuration/label-and-owner-rules) | Un tag che applichi a monitor e alla maggior parte degli altri record. Un record può averne molte. | Vuoi filtrare elenchi, limitare le autorizzazioni di un team o selezionare record nelle regole. |

I gruppi di monitor partono disattivati: attivali in **Impostazioni del progetto → Base → Prodotti**.

## Sonda, agente, collector o Runner?

Per la maggior parte di OneUptime non serve installare nulla: installa qualcosa solo per raggiungere ciò che OneUptime non vede dall'esterno. Ognuno si collega in uscita, con una chiave del proprio tipo.

| Installazione | Cosa fa | Installalo quando | Chiave che usa |
| --- | --- | --- | --- |
| [Sonda personalizzata](/docs/probe/custom-probe) | Esegue i controlli dei tuoi monitor dall'interno della tua rete. | Ciò che controlli è dietro il tuo firewall. Le sonde di OneUptime controllano ciò che è pubblico. | Un proprio ID sonda e una propria chiave |
| [Agente dell'infrastruttura](/docs/monitor/server-monitor) | Riporta CPU, memoria, dischi e processi di una macchina a un monitor legacy server / VM. | Gestisci un monitor server / VM esistente; usa Host per i nuovi server. | La chiave segreta del monitor |
| [OpenTelemetry Collector](/docs/telemetry/hosts) | Invia le metriche, i log e i processi di una macchina. **Aggiungi host** lo installa con un solo comando. | Vuoi una macchina in **Host**, con la sua telemetria. | Una chiave di acquisizione |
| [Agente Kubernetes](/docs/telemetry/kubernetes-agent) | Raccoglie metriche, eventi, log e tracce di un cluster. Lo installi con Helm. | Usi Kubernetes. | Una chiave di acquisizione |
| [Runner](/docs/runbooks/agents) | Esegue i passaggi dei runbook, come Bash, SSH e kubectl, all'interno della tua infrastruttura. | I tuoi runbook devono raggiungere i tuoi host e cluster. | Un proprio Runner ID e una propria chiave |

### Chiave di acquisizione o chiave API?

| Chiave | Cosa ti permette di fare | Dove la crei |
| --- | --- | --- |
| [Chiave di acquisizione](/docs/telemetry/ingestion-keys) | Inviare telemetria al progetto, e nient'altro. | **Impostazioni del progetto → Telemetria e APM → Chiavi di acquisizione** |
| [Chiave API](/docs/permissions/index#chiavi-api) | Leggere e modificare il progetto tramite l'API, la CLI, Terraform o un assistente IA, con le autorizzazioni che le dai. | **Impostazioni del progetto → Avanzato → Chiavi API** |

Nessuna delle due funziona al posto dell'altra.

## Dashboard, dashboard pubblica o pagina di stato?

Scegli in base a chi deve vederla.

| Condivisione | Chi la vede | Usala quando |
| --- | --- | --- |
| [Dashboard](/docs/dashboards/index) | Le persone che accedono al tuo progetto. | Il tuo team segue grafici ed elenchi: uno schermo per la reperibilità, la vista di un team. |
| [Dashboard pubblica](/docs/dashboards/sharing) | Chiunque abbia il link, a meno che tu non aggiunga una password, la limiti ad alcuni indirizzi IP o la pubblichi sul tuo dominio. | Persone esterne al progetto devono vedere i tuoi grafici, come un partner o uno schermo a parete. |
| [Pagina di stato](/docs/status-pages/index) | I tuoi clienti, in pubblico, o solo gli utenti privati che fai entrare. | I clienti vogliono sapere se i tuoi servizi funzionano, ed essere informati su incidenti e manutenzioni. |

Una pagina di stato parla di incidenti e usa i nomi che dai ai tuoi monitor; una dashboard mostra i numeri che ci stanno dietro.

## Monitor Server / VM o Host?

Usa Host per tutti i nuovi server Linux, Windows e macOS. I monitor Server / VM sono legacy: quelli esistenti continuano a funzionare e la creazione di nuovi monitor non li propone più.

| Scelta | Cosa offre | Usalo quando |
| --- | --- | --- |
| [Monitor Server / VM](/docs/monitor/server-monitor) | Monitor legacy alimentato dall'Agente di Infrastruttura, con criteri che aprono avvisi o incidenti su CPU, memoria, disco o processi. | Hai già monitor Server / VM attivi e vuoi mantenerli così come sono. |
| [Host](/docs/telemetry/hosts) | Consigliato per tutti i nuovi server: OpenTelemetry Collector gestito tramite OpAMP, con metriche, log, processi, monitor Host e collegamenti a servizi e trace. | Stai aggiungendo un nuovo server o una VM oppure vuoi osservabilità dell'infrastruttura su tutta la flotta con configurazione remota. |

Un Monitor Server / VM usa la chiave segreta del monitor; Host usa una chiave di acquisizione.

## Monitor Sito Web, API, Sintetico o Real User Monitoring?

I primi tre eseguono controlli programmati da sonde. Il quarto misura ciò che sperimentano realmente browser e app mobili.

| Scelta | Come controlla | Usalo quando |
| --- | --- | --- |
| [Monitor Sito Web](/docs/monitor/website-monitor) | Carica un URL da una sonda e controlla stato HTTP, tempo di risposta, intestazioni e testo della pagina. | Vuoi controlli rapidi di disponibilità per una pagina web o un negozio online. |
| [Monitor API](/docs/monitor/api-monitor) | Invia una richiesta HTTP con metodo, intestazioni e corpo personalizzati, poi valuta campi JSON, stato e latenza. | Vuoi verificare endpoint REST, GraphQL o webhook. |
| [Monitor Sintetico](/docs/monitor/synthetic-monitor) | Esegue uno script Playwright in un vero browser headless su flussi multi-step come accesso e checkout. | Devi testare percorsi interattivi, rendering JavaScript o acquisire schermate. |
| [Real User Monitoring](/docs/rum/index) | Raccoglie caricamenti di pagina, Core Web Vitals, chiamate di rete ed errori frontend da sessioni reali. | Vuoi vedere come gli utenti reali vivono la tua app su dispositivi e regioni diverse. |

Usa le sonde per rilevare interruzioni anche senza traffico e il Real User Monitoring per misurare l'esperienza reale.

## Filtro di scarto, regola di oscuramento, pipeline di log o Scrub It?

Tutti e quattro controllano ciò che viene archiviato nella telemetria. Scegli se vuoi scartare dati, mascherare campi, trasformare log o attivare protezione PII automatica.

| Strumento | Cosa fa | Usalo quando |
| --- | --- | --- |
| [Filtro di scarto](/docs/telemetry/drop-filters-and-scrub-rules) | Scarta log, metriche o trace corrispondenti in ingresso prima che vengano archiviati o fatturati. | Controlli di stato rumorosi o telemetria di debug sprecano spazio e budget. |
| [Regola di oscuramento](/docs/telemetry/drop-filters-and-scrub-rules) | Maschera o calcola l'hash di campi sensibili in log, trace o metriche in fase di ingresso. | Conosci le chiavi o i pattern esatti, come token o email, da oscurare all'arrivo. |
| [Pipeline di log](/docs/telemetry/log-pipelines) | Analizza, arricchisce, rinomina e rimappa gli attributi dei log tramite processori ordinati. | Le righe di log grezze richiedono campi strutturati, gravità o normalizzazione. |
| [Scrub It](/docs/data-security/telemetry) | Rilevamento automatico di PII e segreti di Sicurezza dei dati nei flussi di telemetria, con policy e risultati. | Vuoi scoperta continua di dati sensibili e oscuramento conforme su tutta la telemetria. |

Filtri di scarto e regole di oscuramento agiscono in ingresso prima dello storage; le pipeline di log trasformano il resto.

## Quale funzione IA devo usare?

OneUptime include sei capacità IA per scopi diversi: fare domande, indagare incidenti, eseguire attività operative, correggere codice, collegare agenti esterni e osservare i tuoi LLM.

| Funzione | Cosa fa | Usalo quando |
| --- | --- | --- |
| [Ask AI](/docs/ai/ask-ai) | Chat interattiva su log, metriche, trace, incidenti e monitor del tuo progetto, con citazioni. | Vuoi risposte rapide e query sui tuoi dati operativi in tempo reale. |
| [OneUptime AI](/docs/ai/ai-sre) | Indaga automaticamente nuovi incidenti e avvisi attraverso la telemetria e pubblica i risultati nella timeline. | Vuoi un'analisi automatica della causa principale ogni volta che parte un avviso. |
| [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents) | Agenti autonomi che diagnosticano e risolvono problemi infrastrutturali usando i tuoi runbook e Runner. | Vuoi correzioni operative guidate o automatiche su host e cluster. |
| [Code](/docs/ai/ai-agent) | Si collega ai tuoi repository di codice, diagnostica bug da eccezioni o incidenti e apre pull request. | Vuoi che l'IA risalga al codice sorgente e prepari correzioni. |
| [MCP Server](/docs/ai/mcp-server) | Espone gli strumenti OneUptime tramite Model Context Protocol a client IA esterni come Claude, Cursor e VS Code. | Vuoi che il tuo assistente di codice o operativo legga e agisca su OneUptime. |
| [Osservabilità IA / LLM](/docs/telemetry/ai-llm-observability) | Monitora le tue app IA: latenza dei modelli, consumo di token, costi, prompt ed errori via OpenTelemetry. | Sviluppi funzionalità LLM e vuoi osservarne prestazioni e spesa. |

Le prime cinque ti aiutano a usare OneUptime; Osservabilità IA / LLM monitora le app IA che costruisci.

## Cloud, App Platforms o Serverless?

Tutte e tre mostrano ciò che esegui presso i provider cloud. Scegli in base al livello di astrazione del tuo workload.

| Vista | Cosa traccia | Usalo quando |
| --- | --- | --- |
| [Cloud](/docs/telemetry/cloud-accounts) | Account cloud (AWS, GCP, Azure), risorse di infrastruttura, postura IAM e spesa cloud. | Vuoi visibilità sull'intero account tra VM, bucket, reti e fatturazione. |
| [App Platforms](/docs/telemetry/cloud-environments) | Le piattaforme gestite su cui girano le tue app: Amazon ECS e Fargate, Elastic Beanstalk, App Runner, Google Cloud Run, App Engine, Azure Container Apps, Container Instances e App Service. | Le tue app girano su una PaaS dove build, deploy e log vivono sulla piattaforma. |
| [Serverless](/docs/telemetry/serverless-functions) | Workload Function-as-a-Service come AWS Lambda, Cloud Functions e Azure Functions. | Tracci invocazioni, cold start, durata ed errori per singola funzione. |

Collega un account cloud e Cloud elenca ciò che contiene, funzioni comprese. Un'app su una piattaforma gestita compare in App Platforms, e una funzione in Serverless, quando arrivano i suoi primi dati OpenTelemetry.

## Quale prodotto per database devo usare?

I database compaiono in cinque punti di OneUptime perché telemetria, disponibilità, asserzioni SQL, qualità dei dati e sicurezza rispondono a domande diverse.

| Prodotto | Cosa controlla | Usalo quando |
| --- | --- | --- |
| [Databases](/docs/telemetry/databases) | Telemetria del database: latenza delle query, query lente, connessioni, lock e throughput via OpenTelemetry. | Vuoi osservabilità profonda delle prestazioni di PostgreSQL, MySQL, MongoDB o Redis. |
| [Monitor di salute database](/docs/monitor/database-health-monitor) | Controlla connettività, ritardo di replica, saturazione del pool e salute del motore su pianificazione. | Vuoi avvisi quando un database diventa irraggiungibile o non sano. |
| [Monitor SQL](/docs/monitor/sql-monitor) | Esegue una query SQL personalizzata a intervalli e verifica righe o valori restituiti rispetto a criteri. | Vuoi verificare invarianti di business o operativi direttamente dai risultati SQL. |
| [Data Observability](/docs/data-observability/index) | Traccia freschezza delle tabelle, volumi, modifiche di schema e anomalie in warehouse e pipeline. | I team dati devono sapere quando le tabelle analitiche diventano obsolete o si rompono in silenzio. |
| [Data Security](/docs/data-security/index) | Individua dati sensibili, monitora accessi rischiosi e applica policy di conformità sugli archivi dati. | I team di sicurezza devono trovare PII esposte e verificare gli accessi ai database. |

Inizia da Databases per le prestazioni, Monitor di salute database per l'uptime e Data Observability per la freschezza del warehouse.

## Passaggi successivi

:::cards
- [Glossario](/docs/introduction/glossary): Ogni parola che OneUptime usa, in una o due frasi.
- [Concetti fondamentali](/docs/introduction/core-concepts): Come si collegano i pezzi, in una sola pagina.
- [Guida rapida](/docs/introduction/quickstart): Un monitor, una chiamata a chi è reperibile e una pagina di stato in quindici minuti.
:::

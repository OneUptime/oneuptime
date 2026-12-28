# Eventi di sicurezza (SIEM)

OneUptime conserva gli eventi di sicurezza accanto ai tuoi log, tracce e metriche, e dà a ciascuno la stessa forma, [OCSF](https://schema.ocsf.io/) (l'Open Cybersecurity Schema Framework), qualunque sia il formato in cui è arrivato. Invia eventi da qualsiasi origine, cercali e trova quelli importanti con regole di rilevamento Sigma, threat intelligence e monitor. Ciò che trovano diventa [casi](/docs/telemetry/security-cases) da gestire, e i playbook vi rispondono.

:::cards
- [Inviare eventi](#inviare-eventi-di-sicurezza): Un POST HTTPS, un output di Fluent Bit o una connessione a un prodotto di sicurezza.
- [Cercare e correlare](#esplorare-gli-eventi-di-sicurezza): L'esploratore di eventi e il grafo di correlazione.
- [Cacce](#cacce): Ricerche salvate che vengono eseguite secondo una pianificazione e avvisano le persone quando trovano qualcosa.
- [Regole di rilevamento](#regole-di-rilevamento): Regole Sigma che aprono casi e avvisi.
- [Monitor](#monitor-di-eventi-di-sicurezza): Conteggi su una finestra mobile, con uno stato che si ripristina.
:::

## Come funziona

```mermaid title="Da un'origine di sicurezza a un avviso"
flowchart TB
    subgraph sources["Origini"]
        direction LR
        api["API di ingestione"] ~~~ connections["Connessioni: Sentinel,<br/>CrowdStrike e altre"]
    end
    sources --> normalize["Normalizzati in OCSF,<br/>marcati con la threat intel"]
    normalize --> events["Eventi di sicurezza"]
    events --> rules["Regole di rilevamento<br/>(Sigma)"]
    events --> monitors["Monitor di eventi<br/>di sicurezza"]
    rules --> act["Casi, avvisi<br/>e risultanze"]
    monitors --> act
```

Apri **Prodotti → Eventi di sicurezza**, sotto **Sicurezza**. Il suo menu ha una sezione per ogni parte della sicurezza, e una pagina a sé per ogni cosa che contiene:

| Pagina | Sezione | A cosa serve |
| --- | --- | --- |
| **Panoramica** | Panoramica | Come è configurata la sicurezza, cosa richiede qualcuno adesso e quanto velocemente vengono gestiti i casi |
| **Casi aperti** | Casi di sicurezza | La coda: ogni caso non ancora chiuso, raggruppato per ciò che riguarda |
| **Assegnati a me** | Casi di sicurezza | I casi aperti assegnati a te |
| **Non assegnato** | Casi di sicurezza | I casi aperti che nessuno ha preso in carico |
| **Casi chiusi** | Casi di sicurezza | I casi chiusi con un esito, i più recenti per primi |
| **Tutti i casi** | Casi di sicurezza | Ogni caso, aperto o chiuso |
| **Eventi** | Eventi | Cercare e filtrare ogni evento, e aprirne uno per vedere tutti i suoi campi |
| **Cacce** | Eventi | Ricerche salvate da Eventi, riaperte con un clic o eseguite secondo una pianificazione che avvisa le persone quando trovano qualcosa |
| **Libreria di cacce** | Eventi | Cacce pronte da provare in Eventi o da aggiungere alle tue cacce, ciascuna con gli eventi che legge e se arrivano |
| **Campagne** | Eventi | Ogni indirizzo che ha inviato richieste di attacco, e se qualcuna delle sue richieste è passata |
| **Rischio delle entità** | Eventi | Ogni utente, host e indirizzo, valutato in base a ciò che è stato trovato questa settimana, i più a rischio per primi |
| **Correla** | Eventi | Un grafo degli eventi che condividono un host, un utente o un indirizzo IP |
| **Regole di rilevamento** | Detections | Regole Sigma che girano secondo una pianificazione e aprono casi |
| **Eccezioni delle regole** | Detections | Ciò che le tue regole saltano di proposito, come uno scanner o un test pianificato, ognuno con chi l'ha aggiunto e perché |
| **Elenchi di controllo** | Detections | Gli elenchi con cui le tue regole confrontano gli eventi, come utenti VIP, host critici, hash di file malevoli noti e gli indirizzi da cui gli amministratori possono accedere |
| **Libreria di regole** | Detections | Regole di rilevamento pronte da aggiungere, ognuna con gli eventi che legge e se arrivano, con quelle consigliate segnalate |
| **Threat Intel** | Detections | Feed STIX/TAXII di indicatori malevoli noti |
| **Copertura ATT&CK** | Detections | Le tecniche MITRE ATT&CK coperte dalle tue regole |
| **Playbook** | Playbooks | Passi che vengono eseguiti sui casi, da soli o a mano |
| **Approvazioni** | Playbooks | I passi dei playbook in attesa che qualcuno li approvi o li rifiuti |
| **Esecuzioni** | Playbooks | Cosa ha fatto ogni playbook, passo per passo |
| **Risposta automatica** | Playbooks | I criteri che sottopongono a verifica o bloccano un indirizzo che attacca appena viene fatto il rilevamento, ciascuno con il suo periodo di prova e le sue protezioni |
| **Blocklist** | Playbooks | Gli indirizzi che il tuo progetto blocca, fino a quando e dove viene applicato ogni blocco |
| **Feed della blocklist** | Playbooks | Gli URL segreti da cui i tuoi firewall e proxy leggono la blocklist, e i loro recuperi |
| **Entità protette** | Playbooks | Gli utenti, gli host e gli indirizzi a cui nessun playbook applica il contenimento e che nessun blocco tocca |
| **Impostazioni** | IA | Se OneUptime AI classifica ogni nuovo caso |
| **Connessioni** | Connections | I tuoi log, i prodotti di sicurezza che OneUptime interroga e i SIEM a cui invia |
| **Guida alla configurazione** | Connections | Frammenti per inviare eventi, compilati con la tua chiave di acquisizione |
| **Priorità dei casi** | Impostazioni | Quanto è urgente un caso: le priorità del progetto, la più urgente prima |
| **Obiettivi di risposta** | Impostazioni | Quanto in fretta un caso di ogni priorità deve essere preso in carico e contenuto |
| **Stati dei casi** | Impostazioni | I passaggi che un caso attraversa, e come conta un caso in ciascuno |
| **Campi personalizzati** | Impostazioni | I campi che il tuo team compila in ogni caso, come l'unità aziendale a cui si riferisce |
| **Modelli di note** | Impostazioni | Testo pronto per le note che il tuo team scrive sui suoi casi |
| **Numerazione** | Impostazioni | Il testo davanti ai numeri dei casi e il numero che riceve il prossimo caso |
| **Valutazione del rischio** | Impostazioni | Se il rischio di un'entità apre un caso, a quale rischio, e quanto conta ogni entità |
| **Richieste di cancellazione** | Impostazioni | Le persone cancellate su richiesta, e cosa ha cambiato ogni cancellazione |

**Rilevamenti**, **Playbook**, **IA**, **Connessioni** e **Impostazioni**, che si configurano una volta, restano chiuse finché non le apri. Nuovo alla sicurezza? [Primi passi con la sicurezza](/docs/telemetry/security-getting-started) la configura in due clic.

## Prima di iniziare

I dati di sicurezza li leggono solo i ruoli Proprietario del progetto e Amministratore del progetto e i tre ruoli di sicurezza; gli altri ruoli non vedono nulla in Security Events. Vedi [Ruoli](/docs/permissions/reference#ruoli).

| Ruolo | Cosa può fare |
| --- | --- |
| Amministratore della sicurezza | Tutto: eventi, casi, playbook, regole di rilevamento, feed di threat intel e connessioni |
| Membro della sicurezza | Leggere eventi e threat intel, gestire i casi, eseguire playbook e approvarne i passi, bloccare indirizzi, e creare, modificare ed eliminare regole di rilevamento e feed. Non può configurare playbook né connessioni, né eliminare dati di sicurezza. |
| Visualizzatore della sicurezza | Leggere eventi, casi, playbook, la blocklist, regole, feed, indicatori e connessioni |

## Inviare eventi di sicurezza

:::steps
### Crea una chiave di acquisizione

Apri **Impostazioni del progetto → Telemetria e APM → Chiavi di acquisizione** e fai clic su **Crea chiave di acquisizione**. Gli eventi di sicurezza usano le stesse chiavi del resto della tua telemetria.

### Invia i tuoi eventi

Invia JSON a `/security-events/v1/ingest` con la chiave in `x-oneuptime-token`:

:::tabs
@tab OCSF
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=ocsf" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -H "x-oneuptime-service-name: my-security-source" \
  -d '{ "events": [ { "class_uid": 3002, "severity_id": 4, "status": "Failure", "message": "Failed logon for alice", "actor": { "user": { "name": "alice" } }, "src_endpoint": { "ip": "203.0.113.7", "hostname": "laptop-alice" } } ] }'
```
@tab Google UDM
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=udm" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "metadata": { "event_type": "USER_LOGIN" }, "principal": { "hostname": "laptop-alice", "user": { "userid": "alice" }, "ip": ["203.0.113.7"] }, "security_result": [{ "severity": "HIGH", "action": ["BLOCK"] }] } ] }'
```
@tab Generic JSON
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "severity": "high", "event_type": "ssh_brute_force", "message": "12 failed SSH logins in 60s", "username": "root", "hostname": "web-01", "src_ip": "203.0.113.7" } ] }'
```
:::

L'endpoint risponde `200` appena gli eventi sono in coda. Un evento inviato senza orario, come questi, viene collocato nel momento in cui arriva.

### Trovali in Eventi

Apri **Prodotti → Eventi di sicurezza → Eventi**. Gli eventi compaiono in pochi secondi, con gravità, classe, utente, host e indirizzi IP compilati.
:::

### Formati

| `format` | Cosa legge | Accettato anche |
| --- | --- | --- |
| `ocsf` | JSON di eventi OCSF (`class_uid`, `severity_id` e così via) | Nessuno |
| `udm` | Eventi UDM di Google SecOps (Chronicle) (`metadata.event_type` e così via) | `chronicle`, `google-secops` |
| `google-secops-alert` | Rilevamenti e avvisi di Google SecOps: webhook SOAR e il flusso dei rilevamenti | `secops-alert`, `detection` |
| `crowdsec` | Avvisi di CrowdSec, così come li invia il suo plugin di notifica `http` (vedi [CrowdSec](/docs/integrations/crowdsec)) | `crowdsec-alert` |
| `neuvector` | Payload webhook JSON e syslog di NeuVector (SUSE Security): minacce runtime, incidenti, violazioni, report di scansione CVE e rilevamenti di conformità (vedi [NeuVector](/docs/integrations/neuvector)) | `neuvector-webhook` |
| `generic` | Qualsiasi altro JSON, letto tramite nomi di campo comuni | Nessuno |

Indica il formato con `?format=`, con l'intestazione `x-oneuptime-security-event-format` o con un campo `"format"` di primo livello. Se lo ometti, il formato di ogni evento viene ricavato a parte, così un webhook può mescolare rilevamenti ed eventi grezzi.

- Il corpo può essere un evento, un array di eventi o `{ "events": [...] }`.
- Un batch può essere compresso con gzip e inviato con `Content-Encoding: gzip`: viene letto come lo stesso batch non compresso. L'output `http` di Fluent Bit comprime con `compress gzip`, il sink `http` di Vector con `compression = "gzip"` e l'output `http` di Logstash con `http_compression => true`. Solo il JSON viene letto compresso: un corpo compresso di qualsiasi altro tipo viene rifiutato con `400`.
- L'intestazione `x-oneuptime-service-name` nomina il servizio di telemetria a cui appartengono gli eventi. Senza di essa, appartengono al servizio che prende il nome dal prodotto o dal fornitore del primo evento, oppure a `Security Events`.
- Nulla viene scartato perché non si è riusciti a mapparlo: ogni campo dell'origine arriva negli attributi dell'evento.

### Campi del JSON generico

Un evento generico viene letto tramite nomi di campo comuni:

| Campo dell'evento | Letto dal primo tra |
| --- | --- |
| `message` | `message`, `msg`, `summary`, `description`, `title` |
| `severityName` | `severity`, `severity_name`, `level`, `priority`, `risk_level` |
| `time` | `timestamp`, `time`, `@timestamp`, `event_time`, `created_at` |
| `principalUser` | `user`, `username`, `user_name`, `account`, `actor` |
| `principalHost` | `host`, `hostname`, `computer`, `device`, `machine` |
| `principalIp` | `source_ip`, `src_ip`, `client_ip`, `ip` |
| `targetIp` | `destination_ip`, `dest_ip`, `dst_ip`, `target_ip` |
| `className` | `event_type`, `category`, `type`, `action` |
| `ruleName` | `rule`, `rule_name`, `signature`, `detection` |
| `productName` | `product`, `product_name`, `source`, `log_source` |
| `processName` | `process_name`, `process.name`, `proc.name`, `comm` |
| `processPath` | `process_path`, `Image`, `NewProcessName`, `exe`, `process.executable` |
| `processCommandLine` | `command_line`, `CommandLine`, `cmdline`, `process.command_line`, `proc.cmdline`, `process` |
| `parentProcessName` | `parent_process_name`, `process.parent.name`, `proc.pname` |
| `parentProcessPath` | `parent_process_path`, `ParentImage`, `ParentProcessName`, `process.parent.executable` |
| `parentProcessCommandLine` | `parent_command_line`, `ParentCommandLine`, `process.parent.command_line`, `proc.pcmdline` |

Una parola di gravità diventa un livello OCSF: `info` si legge come Informational, `warning` come Low, `error` come Medium, `alert` come Critical ed `emergency` come Fatal.

### Inoltrare con Fluent Bit

Per inviare log di sicurezza che già raccogli, come quelli di auditd, syslog o Falco, aggiungi a Fluent Bit un output `http`:

```ini title="fluent-bit.conf"
[OUTPUT]
    Name             http
    Match            security.*
    Host             oneuptime.com
    Port             443
    tls              On
    URI              /security-events/v1/ingest
    Format           json
    compress         gzip
    Json_date_key    timestamp
    Json_date_format iso8601
    Header           x-oneuptime-token YOUR_INGESTION_TOKEN
    Header           x-oneuptime-service-name my-security-source
    Retry_Limit      5
```

La pagina **Guida alla configurazione**, sotto **Connessioni**, contiene questi frammenti con il tuo host e la tua chiave già compilati.

### Trovare eventi di sicurezza nei tuoi log

La scheda **I tuoi log**, in cima a **Connessioni**, rende una sorgente i log che invii già a OneUptime. Con **Trova eventi di sicurezza nei tuoi log** attivo, i nuovi log del progetto vengono letti ogni minuto, e ogni accesso SSH o Windows, comando sudo, voce di audit di un cloud, record CEF o LEEF di un prodotto di sicurezza, record di un firewall Palo Alto Networks, FortiGate o Cisco ASA, voce di audit di Kubernetes, attacco web e richiesta di un file sensibile che contengono viene salvato come evento di sicurezza. Vedi [Primi passi con la sicurezza](/docs/telemetry/security-getting-started#trovare-eventi-di-sicurezza-nei-tuoi-log) per cosa copre ciascun tipo.

Ogni tipo arriva a OneUptime come normali log:

| Tipo | Inviarlo da |
| --- | --- |
| Accessi SSH, sudo | Il journal o il log di autenticazione di una macchina Linux, con l'[OpenTelemetry Collector](/docs/telemetry/host-otel-collector) |
| Eventi Windows | Il receiver `windowseventlog` del collector sulla macchina, o un forwarder che scrive ogni evento come JSON, come NXLog o Winlogbeat. Un [host](/docs/telemetry/hosts) aggiunto a OneUptime legge anche Sysmon, Microsoft Defender e PowerShell dove li ha |
| AWS CloudTrail | Un trail consegnato a CloudWatch Logs, letto dal receiver `awscloudwatch` del collector, oppure, per un account collegato in **Cloud**, [Log di audit cloud](#leggere-i-log-di-audit-dei-tuoi-account-cloud) |
| Log di audit di Google Cloud | Un sink di log verso Pub/Sub, letto dal receiver `googlecloudpubsub` del collector con `encoding: raw_text`, oppure, per un progetto collegato in **Cloud**, il suo [stream](/docs/telemetry/cloud-streaming-google-cloud) o [Log di audit cloud](#leggere-i-log-di-audit-dei-tuoi-account-cloud) |
| Log di attività di Azure e di Entra ID | Un'impostazione di diagnostica che trasmette a un Event Hub, letta dal receiver `azureeventhub` del collector con `format: raw`, oppure all'hub eventi dello [stream](/docs/telemetry/cloud-streaming-azure) di una sottoscrizione collegata, oppure, per il log attività di una sottoscrizione collegata in **Cloud**, [Log di audit cloud](#leggere-i-log-di-audit-dei-tuoi-account-cloud) |
| Log di Azure Key Vault, Storage e SQL | L'impostazione di diagnostica di una risorsa, che trasmette a un Event Hub, letta dal receiver `azureeventhub` del collector con `format: raw`, oppure le impostazioni di diagnostica dello [stream](/docs/telemetry/cloud-streaming-azure) di una sottoscrizione collegata, quando trasmette i log. Vedi [Log di audit propri delle risorse Azure](#log-di-audit-propri-delle-risorse-azure) |
| Audit trail di OpenStack | Le notifiche e il filtro di audit di un cloud inviati ai suoi log con `driver = log`, letti dal [profilo dei log](/docs/telemetry/openstack#chi-ha-fatto-cosa) dell'agente |
| CEF, LEEF | Il syslog del prodotto, inoltrato da [rsyslog](/docs/telemetry/syslog) |
| Palo Alto Networks, FortiGate, Cisco ASA | Il syslog del firewall stesso, inoltrato da [rsyslog](/docs/telemetry/syslog) |
| Log di audit di Kubernetes | Il file di log di audit dell'API server, letto dal receiver `filelog` del collector |
| Attacchi web | Il log di accesso di un server web, o quello di HAProxy, letto dal receiver `filelog` del collector |

Su **I tuoi log**, ogni tipo indica quando è stato trovato l'ultima volta, e **Verifica una riga di log** mostra cosa diventa una riga che incolli, prima che ne arrivi una. OneUptime la legge come le scansioni leggono i tuoi log, con i tuoi [proxy attendibili](#proxy-attendibili) e le impostazioni dei tuoi log di accesso, quindi indica il client che indicherà l'evento salvato, e non salva nulla.

Una minaccia che un prodotto di sicurezza scrive nei tuoi log, come un rilevamento CEF o LEEF o una minaccia di Palo Alto Networks, FortiGate o Cisco ASA, apre un [caso](/docs/telemetry/security-cases) come fa l'avviso di un prodotto collegato, e aumenta il rischio dell'utente, dell'host o dell'indirizzo che nomina. **Apri casi a partire da**, su **I tuoi log**, indica da quale gravità: **Alta e superiori** a meno che tu non ne scelga un'altra, oppure **Mai**. Gli accessi e le connessioni bloccate del prodotto restano eventi, che le tue regole leggono.

Un record che raggiunge OneUptime per due vie viene salvato una sola volta: un accesso di Microsoft Entra ID letto dalla sua connessione ed esportato da Azure nei tuoi log, un record CloudTrail nei tuoi log e nel log di audit di un account AWS collegato, oppure un record di audit che lo stream di un account cloud invia e che anche **Log di audit cloud** legge.

#### Log di audit propri delle risorse Azure

Un Key Vault, un account di archiviazione e un database Azure SQL tengono ciascuno un proprio log di audit, che riporta ogni richiesta. Diventa un evento di sicurezza solo ciò che un team di sicurezza esamina:

| Risorsa | Cosa diventa un evento di sicurezza |
| --- | --- |
| Key Vault (`AuditEvent`) | Una richiesta che il vault ha rifiutato; un segreto consegnato; un segreto, una chiave, un certificato o il vault stesso eliminati, eliminati definitivamente o sottoposti a backup; i suoi criteri di accesso modificati; e una modifica a ciò che contiene. Non la risposta 401 che ogni client di un SDK di Azure riceve alla sua prima chiamata, fatta senza token per conoscere il tenant: Key Vault la scrive nel log sotto la sua operazione `Authentication` |
| Account di archiviazione (`StorageRead`, `StorageWrite`, `StorageDelete`) | Una richiesta rifiutata per mancanza di un diritto; una servita senza alcuna credenziale, tranne le pagine di un sito web statico e una richiesta preliminare CORS; l'elenco di accesso di un contenitore, di una condivisione, di una coda o di una tabella modificato, o uno di essi eliminato per intero; e una scrittura o un'eliminazione firmata da una firma di accesso condiviso (SAS). Non una lettura riuscita, nemmeno con una SAS |
| Azure SQL (`SQLSecurityAuditEvents`) | Un accesso non riuscito; un accesso su una nuova connessione, non il riutilizzo di una connessione di un pool; un'autorizzazione concessa, negata o revocata, il membro di un ruolo o una password modificati, una rappresentazione, e un login, un utente o un ruolo creati, modificati o eliminati; e un'azione il cui controllo delle autorizzazioni non è riuscito. Non un batch, la maggior parte di un audit |

Le letture riuscite di un account di archiviazione sono la maggior parte di ciò che scrive nel log: una SAS è il modo in cui la maggior parte delle app consegna file ai browser. Restano nei log, intere, nella scheda **Log** dell'account: cerca lì `"type":"SAS"` per vedere cosa ha letto una firma di accesso condiviso. Ogni evento nomina la sua risorsa con il suo ID, e quello di un servizio di archiviazione anche il suo account, quindi compare nella pagina **Eventi di sicurezza** di quella risorsa, e un record che arriva due volte viene salvato una sola volta.

### Leggere i log di audit dei tuoi account cloud

Un account AWS, un progetto Google Cloud o una sottoscrizione Azure [collegati in **Cloud**](/docs/telemetry/cloud-accounts) non hanno bisogno di alcuna pipeline di log. Attiva **Log di audit cloud**, in **I tuoi dati OneUptime** su **Connessioni**, e ogni lettura dell'account conserva il suo log di audit come eventi di sicurezza:

| Cloud | Cosa viene letto |
| --- | --- |
| AWS | Gli eventi di gestione di CloudTrail che modificano qualcosa, in ogni Regione usata dall'account: accessi alla console, modifiche e chiamate che AWS ha rifiutato |
| Google Cloud | Il log di audit Admin Activity: modifiche alle risorse e a chi può raggiungerle, e chiamate che Google ha rifiutato |
| Azure | Il log attività: modifiche nella sottoscrizione, operazioni non riuscite, rifiuti di Azure Policy e avvisi di Defender for Cloud |

- Ogni record viene letto come lo legge **I tuoi log** da una pipeline, così le regole CloudTrail, Google Cloud e Azure della libreria delle regole lo riconoscono.
- Un evento riceve l'ora in cui viene salvato, con l'ora propria del record in `oneuptime.cloud.record_time`: un log di audit raggiunge OneUptime con minuti di ritardo, e una regola legge gli eventi in base alla loro ora.
- La lettura dell'account non porta altro: gli eventi di dati, i log Data Access e i log di Microsoft Entra ID richiedono ancora **I tuoi log** o una [connessione](/docs/integrations/microsoft-entra-id).
- Ogni evento nomina le risorse cloud di cui parla il suo record con i loro ID - un ARN, un ID di risorsa Azure, un nome di risorsa Google Cloud - quindi compare nella pagina **Eventi di sicurezza** di ciascuna, e in quella di una funzione serverless non appena la sua telemetria imposta `cloud.account.id` e `cloud.region`.

### Le sonde di OneUptime nei tuoi flussi di rete

Attiva **Flussi di rete**, in **I tuoi dati OneUptime** su **Connessioni**, e i flussi che i tuoi dispositivi di rete esportano vengono letti per cercare scansioni delle porte, sweep di rete, traffico con indirizzi noti come malevoli e grandi trasferimenti verso l'esterno. Il lavoro di una sonda lì sembra una scansione: interrogare 40 dispositivi via SNMP raggiunge la porta 161 su 40 host ogni cinque minuti. Per questo il traffico di una delle sonde di OneUptime che è esattamente ciò che la sonda è configurata per fare viene messo da parte:

- i dispositivi di rete che interroga, con ping e via SNMP sulla loro porta;
- l'intervallo di ciascun suo rilevamento, mentre la scansione è in corso;
- gli host e le porte che i suoi monitor controllano.

Viene conservato come evento informativo, `oneuptime-probe-traffic`, che nomina la sonda, e nessuna regola lo legge. **Flussi di rete** dice quanti ne sono stati messi da parte nell'ultimo giorno, con **Vedili**. Qualsiasi altra cosa dall'indirizzo di una sonda viene contata come il traffico di chiunque, e uno sweep o una scansione oltre il lavoro della sonda viene segnalato, nominando la sonda. Una sonda è riconosciuta dall'indirizzo da cui si collega e dagli indirizzi delle sue interfacce di rete, che elenca ogni volta che si collega. Una sonda personalizzata senza la rete dell'host, come un pod Kubernetes o un container su una rete bridge Docker, è riconosciuta anche dagli indirizzi del suo host, che le indica `PROBE_HOST_IP_ADDRESSES`: finché non li ha, le sue interrogazioni partono da un indirizzo da cui non è riconosciuta e vengono segnalate come sweep. Vedi [Cosa invia una sonda quando comunica](/docs/probe/custom-probe#cosa-invia-una-sonda-quando-comunica).

### Collegare un prodotto di sicurezza

**Connessioni** interroga per te un prodotto di sicurezza e ne importa i nuovi record come eventi di sicurezza. Una connessione contiene le impostazioni del prodotto e una credenziale cifrata; un worker la interroga all'intervallo che imposti e salta i record già importati. Una credenziale salvata viene inviata solo all'indirizzo per cui è stata inserita: cambiare il server, la regione o il tenant la richiede di nuovo.

| Prodotto | Importa | Guida alla configurazione |
| --- | --- | --- |
| Google SecOps (Chronicle) | Rilevamenti di regole, rilevamenti curati e avvisi, come Detection Findings | [Google SecOps](/docs/integrations/google-secops) |
| Microsoft Sentinel | Incidenti, come Incident Findings | [Microsoft Sentinel](/docs/integrations/microsoft-sentinel) |
| Microsoft Defender XDR | Avvisi, come Detection Findings | [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr) |
| CrowdStrike Falcon | Avvisi, come Detection Findings | [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) |
| Splunk Enterprise Security | Notable event, o qualsiasi ricerca, come Detection Findings | [Splunk Enterprise Security](/docs/integrations/splunk) |
| Elastic Security | Avvisi di rilevamento, come Detection Findings | [Elastic Security](/docs/integrations/elastic-security) |
| AWS Security Hub | Finding, come Detection e Compliance Findings | [AWS Security Hub](/docs/integrations/aws-security-hub) |
| Okta System Log | Eventi di accesso, MFA, account e criteri | [Okta System Log](/docs/integrations/okta) |
| Microsoft Entra ID | Accessi, modifiche alla directory e rilevamenti di rischio, se lo scegli gli accessi in background e delle app non riusciti, e dal log di audit di Microsoft 365 l'inoltro della posta, le condivisioni e i verdetti di phishing | [Microsoft Entra ID](/docs/integrations/microsoft-entra-id) |
| Google Workspace | Accessi, i rilevamenti di Google, le modifiche di amministrazione e gli accessi concessi alle app, e le condivisioni in Drive | [Google Workspace](/docs/integrations/google-workspace) |
| Cloudflare | Ciò che il suo firewall ha bloccato, sottoposto a challenge e registrato all'edge, come HTTP Activity | [Cloudflare](/docs/integrations/cloudflare) |
| CrowdSec | Gli avvisi che il suo plugin di notifica invia, come Detection Findings, e il ban degli indirizzi che blocchi | [CrowdSec](/docs/integrations/crowdsec) |
| NeuVector | Avvisi runtime sui container e report di scansione CVE inviati tramite webhook JSON, più quarantena dei container dai playbook | [NeuVector](/docs/integrations/neuvector) |

- Gli avvisi propri del prodotto di livello pari o superiore a **Apri casi da** (**Alta e superiori** a meno che tu non scelga un altro livello, oppure **Mai**) aprono [casi](/docs/telemetry/security-cases), raggruppati per l'utente, l'host o l'indirizzo che riguardano.
- Una connessione legge i record in base al momento in cui il prodotto li ha creati, non al momento dell'attività che descrivono. Una regola SIEM che gira ogni ora crea rilevamenti molto dopo gli eventi corrispondenti, e vengono comunque importati.
- La prima interrogazione guarda indietro di 24 ore, così una nuova connessione mostra subito i record recenti.
- Una connessione CrowdSec non viene mai interrogata: CrowdSec invia ogni avviso appena lo genera, tramite la notifica che fornisce **Invia avvisi**, nella riga della connessione.
- **Testa la connessione**, nella riga della connessione, verifica l'accesso al prodotto e che i worker di OneUptime siano in funzione, senza importare nulla. **Esegui ora** interroga subito.

## Cosa contiene un evento

Ogni evento viene salvato con campi tipizzati e il suo payload di origine:

| Gruppo | Campi |
| --- | --- |
| Classificazione | `categoryName`, `className`, `activityName`, `statusName`, con i loro ID OCSF (`categoryUid`, `classUid`) |
| Gravità | `severityName`, uno tra Unknown, Informational, Low, Medium, High, Critical, Fatal o Other, e `severityId` |
| Chi l'ha fatto | `principalUser`, `principalHost`, `principalIp`, `principalProcess` |
| Cosa ha toccato | `targetUser`, `targetHost`, `targetIp`, `targetPort`, `targetResource` |
| Il processo | `processName`, `processPath` e `processCommandLine`: in un'attività di processo, il processo avviato, aperto, iniettato o terminato, altrimenti il processo che ha agito. `parentProcessName`, `parentProcessPath` e `parentProcessCommandLine`: il processo che lo ha avviato |
| Origine | `productName`, `vendorName`, `ruleId`, `ruleName`, `eventUid` |
| Contenuto | `message`, `mitreTactics`, `mitreTechniques` e `observables`: ogni utente, host, indirizzo IP, dominio e hash estratto dall'evento |
| Attributi | L'intero payload di origine, appiattito in chiavi con punti |

Gli eventi memorizzati prima di OneUptime 14.0.84 lasciano vuoti i campi del processo e indicano il loro processo solo come `principalProcess`, il processo che ha agito. Non vengono completati in seguito: conservano ciò con cui sono stati memorizzati fino alla fine della loro conservazione.

### Quale indirizzo indica un evento

Un evento indica l'indirizzo da cui è arrivata una richiesta solo quando il mittente della richiesta non può averlo scritto. Quell'indirizzo è verificato e diventa l'**IP di origine** dell'evento: le regole di rilevamento lo contano, la threat intelligence lo confronta e il **Piano di risposta** di un caso propone di bloccarlo. Qualsiasi altro indirizzo indicato da una richiesta è solo dichiarato: l'evento lo conserva come **IP dichiarato**, e niente lo conta o lo blocca.

- L'indirizzo proprio della connessione è verificato: il `network.peer.address` di uno span server, il primo campo di una riga del log di accesso di un server web, o il client che HAProxy scrive per primo nelle sue righe. Nessuno può scriverlo in una richiesta.
- Dietro un proxy di cui ti fidi, l'indirizzo della connessione è quello del proxy, e il client è l'indirizzo che il proxy ha inoltrato in `X-Forwarded-For`. Ogni proxy aggiunge l'indirizzo da cui ha ricevuto la connessione, quindi OneUptime legge l'intestazione da destra e prende il primo indirizzo che non è un proxy di cui ti fidi. Ciò che un mittente scrive nell'intestazione finisce alla sua sinistra e resta una dichiarazione.
- Un indirizzo che una richiesta indica su se stessa è dichiarato: `client.address`, che la strumentazione compila dalla parte sinistra dell'intestazione, il resto di `X-Forwarded-For` e `Forwarded`.

Un indirizzo dichiarato non viene mai bloccato da un caso: chiunque può inviare `X-Forwarded-For: 192.0.2.44`, e un blocco taglierebbe fuori chiunque sia 192.0.2.44. Un evento con solo un indirizzo dichiarato ha un **Piano di risposta** che ti dice di trovare quello vero nei log del tuo bilanciatore di carico o del tuo firewall.

Un evento il cui client è stato inoltrato da un proxy attendibile dice da quali proxy è passato, come **Inoltrato da**: nell'ordine in cui li elenca `X-Forwarded-For`, con l'indirizzo della connessione stessa per ultimo. Sono in `oneuptime.request.forwarded_by`, e **Verifica una riga di log** dice perché ognuno è attendibile.

Registra due cose sugli span server della tua app perché i suoi indirizzi siano verificati: l'indirizzo proprio della connessione, `network.peer.address`, che le strumentazioni HTTP di OpenTelemetry impostano, e, dietro un proxy, l'intestazione `X-Forwarded-For`, che registrano come `http.request.header.x-forwarded-for` quando la elenchi in `OTEL_INSTRUMENTATION_HTTP_CAPTURE_HEADERS_SERVER_REQUEST`. Un log di accesso JSON si legge allo stesso modo: il suo campo client, come `remote_addr`, è l'indirizzo della connessione, e il suo campo `http_x_forwarded_for` è l'intestazione.

#### Proxy attendibili

Eventi di sicurezza si fida di un proxy che dice chi era il suo client quando il suo indirizzo è:

| Attendibile | Perché |
| --- | --- |
| Elencato in **Proxy attendibili** | L'hai elencato tu |
| Negli intervalli pubblicati di un edge che hai connesso, come [Cloudflare](/docs/integrations/cloudflare) | Finché la connessione esiste |
| Uno dei tuoi bilanciatori di carico delle applicazioni: i suoi indirizzi pubblici, gli indirizzi privati propri di un bilanciatore di carico AWS, la subnet di un Azure Application Gateway, o una subnet solo proxy di Google Cloud da cui si connettono solo i tuoi Application Load Balancer | A meno che tu non disattivi **I tuoi bilanciatori di carico** |
| Uno dei front-end di Google, dietro il tuo Google Cloud Application Load Balancer | Con i tuoi bilanciatori di carico, a meno che anche un tuo bilanciatore di carico proxy TCP o SSL si connetta da lì |
| Privato, di loopback o link-local, come `10.0.0.5` | Finché **Indirizzi privati** è attivo |

Gli indirizzi da cui si connette uno dei tuoi bilanciatori di carico che lavorano a livello TCP non sono mai attendibili, anche se in elenco: vedi [Proxy che lavorano a livello TCP](#proxy-che-lavorano-a-livello-tcp).

**Eventi di sicurezza → Connessioni → Altre impostazioni** contiene **Proxy attendibili**, l'elenco che scrivi tu, e **Attendibili automaticamente**, che mostra il resto e perché. Elenca un proxy in **Proxy attendibili**, un indirizzo o un intervallo per riga, quando nient'altro lo considera attendibile: una CDN che non hai connesso, un bilanciatore di carico che raggiunge la tua app via internet, un reverse proxy come nginx su un server con un indirizzo pubblico davanti alla tua app o, finché **Indirizzi privati** è disattivato, un proxy HTTP nella tua rete, come il tuo ingress. Finché non lo fai, ogni attacco che passa da lì viene attribuito al proxy. Un intervallo più ampio di quello di un proxy, come `0.0.0.0/0`, viene rifiutato: considererebbe attendibile ogni indirizzo, quindi chiunque potrebbe scegliere l'indirizzo a cui viene attribuito un attacco. Un Proprietario del progetto, un Amministratore del progetto o un Amministratore della sicurezza modifica l'elenco, e ogni modifica è nel [log di audit](/docs/configuration/audit-logs) del progetto.

I tuoi bilanciatori di carico delle applicazioni sono quelli che elencano i tuoi [account cloud connessi](/docs/telemetry/cloud-accounts): AWS Application Load Balancer, AWS Classic Load Balancer i cui listener sono tutti HTTP o HTTPS, Google Cloud Application Load Balancer e Azure Application Gateway. Ognuno aggiunge a `X-Forwarded-For` il client che inoltra, e ognuno è attendibile in base agli indirizzi da cui raggiunge la tua app, così che un attacco che passa da esso non venga mai attribuito al bilanciatore di carico:

- I suoi indirizzi pubblici. Un bilanciatore di carico di Google Cloud aggiunge il proprio indirizzo dopo quello del client, e un Application Gateway raggiunge un backend pubblico dal proprio indirizzo.
- Gli indirizzi privati propri di un bilanciatore di carico AWS, da cui raggiunge la tua app: le sue interfacce di rete nelle sue subnet. Nient'altro in quelle subnet è attendibile. OneUptime li legge con `ec2:DescribeNetworkInterfaces`; se **Attendibili automaticamente** dice che non è stato possibile leggere gli indirizzi privati di un bilanciatore di carico, esegui di nuovo il comando di configurazione della tua connessione AWS. I nuovi indirizzi di un bilanciatore di carico sono attendibili dopo la successiva lettura del suo account cloud.
- La subnet di un Azure Application Gateway, che non può contenere altro che Application Gateway, finché ogni gateway al suo interno inoltra HTTP. Un gateway con un listener TCP o TLS passa ciò che ha scritto un client, quindi né la sua subnet né il suo indirizzo pubblico sono attendibili.

**I tuoi bilanciatori di carico**, su **Attendibili automaticamente**, li elenca, e un Proprietario del progetto, un Amministratore del progetto o un Amministratore della sicurezza può disattivarlo.

Dietro un Application Load Balancer esterno globale di Google Cloud, o uno classico, le connessioni della tua app arrivano dai front-end di Google, non dall'indirizzo del bilanciatore di carico stesso. Quindi, finché un progetto Google Cloud connesso ne ha uno, Eventi di sicurezza considera attendibili anche gli intervalli dei front-end: `35.191.0.0/16`, `130.211.0.0/22` e `2600:2d00:1:1::/64`, come li elencano le [regole firewall del bilanciamento del carico](https://cloud.google.com/load-balancing/docs/firewall-rules) di Google. **I tuoi bilanciatori di carico** li mostra nell'ultima riga dell'elenco, con i bilanciatori di carico che li portano, e il suo interruttore disattiva anche loro. Nessuno fuori da Google si connette da questi intervalli, e considerarli attendibili non permette mai a nessuno di indicare un client: una richiesta che passa dal bilanciatore di carico di qualcun altro termina il suo `X-Forwarded-For` con l'indirizzo di quel bilanciatore di carico, che non è tuo, quindi l'evento indica quello. Ma i bilanciatori di carico proxy TCP e SSL di Google si connettono dagli stessi intervalli e passano una richiesta così come l'ha inviata il client, quindi finché ne esiste uno tuo, o non è stato possibile elencare tutti i bilanciatori di carico, gli intervalli non sono attendibili, e la riga dice perché. Se un bilanciatore di carico del genere si trova in un progetto Google Cloud che non hai connesso, connettilo, oppure disattiva **I tuoi bilanciatori di carico**. Le versioni precedenti di questa documentazione dicevano di elencare `35.191.0.0/16` e `130.211.0.0/22` in **Proxy attendibili**: finché un tuo bilanciatore di carico proxy TCP o SSL si connette da lì, non sono attendibili nemmeno se elencati, e **Proxy attendibili** avvisa di ogni tuo intervallo che li contiene. Puoi toglierli dall'elenco: **I tuoi bilanciatori di carico** li considera attendibili quando è sicuro.

Nient'altro di tuo è attendibile automaticamente: non i tuoi host, nodi Kubernetes, sonde o macchine virtuali, né un gateway NAT, né un Network, Gateway o Azure Load Balancer. Non inoltrano nessuno, o passano una richiesta così com'è arrivata, quindi ciò che gira su di essi potrebbe indicare qualsiasi client: una richiesta che un monitor invia con intestazioni proprie, un pod, un portatile dietro il gateway. Se uno di essi è il tuo proxy, aggiungilo a **Proxy attendibili**. Un ingress Kubernetes è attendibile come il bilanciatore di carico che è: un ingress GKE è un Google Cloud Application Load Balancer, un ingress Application Gateway di AKS un Application Gateway, e un ingress EKS di classe `alb` un AWS Application Load Balancer. Un controller di ingress dentro il tuo cluster inoltra da un indirizzo privato, attendibile finché **Indirizzi privati** è attivo; finché è disattivato, elenca i suoi indirizzi.

Una modifica a uno qualsiasi di questi ha effetto entro un minuto, e un nuovo bilanciatore di carico diventa attendibile entro cinque.

#### Proxy che lavorano a livello TCP

Un proxy che lavora a livello TCP non aggiunge nulla a `X-Forwarded-For`: passa l'intestazione che ha scritto il client, e la tua app vede la connessione arrivare dal proxy. Se fosse attendibile, lascerebbe a un client la scelta dell'indirizzo a cui viene attribuito un attacco, e gli farebbe bloccare l'indirizzo di qualcun altro. Ne sono esempi un AWS Network Load Balancer senza conservazione dell'IP del client, i proxy Network Load Balancer di Google Cloud, HAProxy in `mode tcp`, il modulo `stream` di nginx e un Service Kubernetes con `externalTrafficPolicy: Cluster`, che consegna al tuo ingress ogni connessione dall'indirizzo di un nodo.

OneUptime trova quelli che elencano i tuoi [account cloud connessi](/docs/telemetry/cloud-accounts), e non considera mai attendibili gli indirizzi da cui si connettono, anche quando **Proxy attendibili** li elenca:

- Un proxy Network Load Balancer regionale o interregionale di Google Cloud: la subnet solo proxy della sua regione e della sua rete VPC, che tutti i bilanciatori di carico lì condividono, per il suo intervallo IPv4 e, quando la subnet è dual-stack, per il suo intervallo IPv6. Finché solo i tuoi Application Load Balancer usano una subnet solo proxy, nient'altro può trovarsi lì, ed è attendibile come loro.
- Un proxy Network Load Balancer esterno globale o classico di Google Cloud: i front-end di Google.
- Un AWS Network Load Balancer che non conserva l'indirizzo del client stesso, dai propri indirizzi, uno in ciascuna delle sue subnet, così qualsiasi altra cosa tua in quelle subnet che sia un proxy resta attendibile: uno con un gruppo di destinazione di istanze o indirizzi IP, su TCP o TLS, con la conservazione dell'IP del client disattivata (le destinazioni IP la hanno disattivata finché non la attivi); uno dual-stack, che consegna un client IPv6 a destinazioni IPv4 dal proprio indirizzo; o uno di cui OneUptime non ha potuto leggere i gruppi di destinazione. Finché non è possibile leggere i suoi indirizzi, nessuna delle sue subnet è attendibile.
- Un AWS Classic Load Balancer con un listener TCP o SSL, dalle subnet in cui si trova.
- Un Azure Application Gateway con un listener TCP o TLS: la sua subnet e il suo indirizzo pubblico.

**Attendibili automaticamente** li elenca sotto **Non attendibili, anche se in elenco**, ognuno con il motivo. Dietro uno di essi, mantieni sulla connessione l'indirizzo del client stesso: attiva la conservazione dell'IP del client, oppure metti davanti un Application Load Balancer. I bilanciatori di carico AWS vengono letti con l'inventario del tuo account cloud, quindi una modifica appare dopo la lettura successiva.

Per un proxy che OneUptime non può vedere, disattiva **Indirizzi privati**, in **Attendibili automaticamente**. Disattivato, un indirizzo privato è attendibile solo se è elencato in **Proxy attendibili** o appartiene a uno dei tuoi bilanciatori di carico, quindi elenca prima i tuoi proxy HTTP nella tua rete: finché non lo fai, ogni attacco che passa da uno di essi viene attribuito a esso. Un nuovo progetto parte con **Indirizzi privati** disattivato. Un progetto di prima continua a considerare attendibili gli indirizzi privati come prima: **Attendibili automaticamente** dice che cosa rischia, e lo dice anche la **Panoramica** di Eventi di sicurezza, una sola volta, a chi può cambiarlo, finché non viene disattivato o qualcuno nasconde l'avviso. Un Proprietario del progetto, un Amministratore del progetto o un Amministratore della sicurezza lo cambia, e ogni modifica è nel log di audit del progetto.

Qualunque cosa tu scelga, un indirizzo non viene mai bloccato automaticamente quando è arrivato tramite un indirizzo privato che non è elencato né è di uno dei tuoi bilanciatori di carico: la [risposta automatica](/docs/telemetry/security-automatic-response) lo lascia a una persona, e il passaggio **Blocca indirizzo** di un playbook attende un'approvazione, anche quello con l'approvazione disattivata, indicando il proxy da cui è arrivato. Il **Piano di risposta** di un caso lo dice accanto al blocco dell'indirizzo: da quale proxy è arrivato, perché OneUptime non considera attendibile quel proxy e come elencarlo. Una persona che lo blocca da lì decide da sé. Dietro un tuo proxy HTTP privato, elencalo in **Proxy attendibili**, e la risposta automatica agisce su ciò che inoltra.

#### Log di accesso che terminano con X-Forwarded-For

Dietro un bilanciatore di carico, molti server web registrano l'indirizzo inoltrato per ultimo, come fa il formato `main` di nginx stesso:

```nginx
log_format main '$remote_addr - $remote_user [$time_local] "$request" '
                '$status $body_bytes_sent "$http_referer" '
                '"$http_user_agent" "$http_x_forwarded_for"';
```

Una riga non dice mai cosa sono i suoi campi, quindi il suo ultimo campo viene letto come `X-Forwarded-For` solo dopo che attivi **Log che terminano con X-Forwarded-For**, su **Log di accesso** in **Altre impostazioni**, e solo:

- quando il primo campo della riga è un proxy di cui ti fidi: una riga di un client che ha raggiunto direttamente il tuo server web è di quel client;
- nel formato combined, con esattamente un campo tra virgolette dopo lo user agent e niente dopo;
- quando quel campo è `-` o un elenco di indirizzi il cui ultimo non ha porta.

Lascialo disattivato quando il tuo formato termina con un'altra intestazione che contiene un indirizzo, come `X-Real-IP`, o quando il tuo server web scrive le intestazioni senza fare l'escape delle loro virgolette, come fa `morgan` di Express: lo user agent di una richiesta potrebbe allora aggiungere un campo. Un log di accesso JSON non ha bisogno di alcun interruttore, perché i suoi campi hanno un nome.

#### Il tuo formato di log

Se i tuoi server web mettono `X-Forwarded-For` in un punto diverso dalla fine, indica il loro formato: **Formato di log**, su **Log di accesso** in **Altre impostazioni**. Incolla il tuo `log_format` di nginx così come lo scrive il tuo `nginx.conf`, oppure parti da uno noto, il `main` di nginx o l'`upstreaminfo` di ingress-nginx. Per esempio, un formato che registra dopo l'intestazione quanto è durata ogni richiesta:

```nginx
log_format timed '$remote_addr - $remote_user [$time_local] "$request" '
                 '$status $body_bytes_sent "$http_referer" '
                 '"$http_user_agent" "$http_x_forwarded_for" $request_time';
```

Ogni riga nel tuo formato viene letta campo per campo: l'indirizzo che si è connesso da `$remote_addr`, e `X-Forwarded-For` da `$http_x_forwarded_for`, ovunque il formato lo metta. Viene letto come qualsiasi `X-Forwarded-For`: solo quando `$remote_addr` è un proxy attendibile, e da destra. Nessun altro campo viene mai preso per l'uno o per l'altro, e una riga che non è nel tuo formato viene letta come prima, con **Log che terminano con X-Forwarded-For** che decide il suo ultimo campo.

- nginx fa l'escape delle virgolette che un client invia, come `\x22`, quindi ogni virgoletta in una riga è una del tuo formato. Una riga con più virgolette del tuo formato, come la scrive un server che non ne fa l'escape (`escape=none`, `morgan` di Express), non è una riga del tuo formato, e nulla in essa viene letto come tale.
- **Formato di log** rifiuta un formato il cui `X-Forwarded-For` o `$remote_addr` non si può distinguere dai campi accanto, come un'intestazione senza virgolette tra due campi che scrive un client, e dice di metterlo tra virgolette, come `"$http_x_forwarded_for"`.
- L'`upstreaminfo` di ingress-nginx non registra `X-Forwarded-For`, quindi il client di ogni riga è il suo `$remote_addr`. Se davanti c'è un Application Load Balancer o un altro proxy HTTP, aggiungi `"$http_x_forwarded_for"` al tuo `log-format-upstream` per leggere il client che ha inoltrato. Dietro un Network Load Balancer, che passa l'intestazione scritta dal client, non farlo.
- Quando nginx imposta da sé `$remote_addr` a partire da `X-Forwarded-For`, con il suo modulo realip o con `use-forwarded-headers` di ingress-nginx, crede a chiunque indichino `set_real_ip_from` o `proxy-real-ip-cidr`, e il valore predefinito di ingress-nginx indica tutti. Registra l'indirizzo che si è davvero connesso, `$realip_remote_addr`, accanto a `$http_x_forwarded_for`: Eventi di sicurezza legge allora `$realip_remote_addr` come la connessione, `$remote_addr` solo come una dichiarazione, e decide con i tuoi proxy attendibili.

Un Proprietario del progetto, un Amministratore del progetto o un Amministratore della sicurezza lo indica, e ogni modifica è nel log di audit del progetto.

#### I log di HAProxy

Le righe `option httplog` e `option httpslog` di HAProxy vengono lette così come HAProxy le scrive, anche dietro l'intestazione syslog che rsyslog aggiunge in `/var/log/haproxy.log`, e non hanno bisogno di un **Formato di log**: un formato che hai indicato per i tuoi server web le lascia come sono. Ogni evento nomina il client, ciò che HAProxy ha risposto e la richiesta, e conserva frontend, backend e server in `haproxy.frontend_name`, `haproxy.backend_name` e `haproxy.server_name`.

- HAProxy scrive l'indirizzo che si è connesso a lui. Dietro un load balancer, fai scrivere invece il client a HAProxy: accetta il protocollo PROXY dal load balancer (`accept-proxy` sulla sua riga `bind`), oppure imposta il client dall'`X-Forwarded-For` del load balancer con `http-request set-src`, solo per le connessioni del load balancer. Nulla di ciò che una richiesta porta con sé, come un'intestazione catturata da HAProxy, viene letto come client.
- La dimensione che HAProxy registra conta anche le intestazioni, quindi un 200 per un file con segreti, come `/.env`, non dice nulla di ciò che è stato inviato, e non è un evento. Il log di accesso del server web dietro HAProxy registra la dimensione di ciò che ha inviato.

### Nascosto da una regola di pulizia

Una regola di indirizzo IP che cancella o maschera i tuoi log o le tue tracce nasconde l'indirizzo da cui è arrivato un attacco prima che Eventi di sicurezza li legga. L'evento viene comunque salvato, senza indirizzo, e ovunque nominerebbe l'indirizzo dice che una regola di mascheramento l'ha nascosto:

- **IP di origine**, nel pannello dell'evento, nomina la regola che l'ha nascosto quando può, come link alle **Regole di mascheramento** dei log o delle tracce. Il filtro accanto mostra ogni evento il cui indirizzo è stato nascosto da una regola di mascheramento.
- **IP di destinazione** dice lo stesso quando una regola ha nascosto dove è andata una connessione: la destinazione di un firewall, o dove sono stati inviati dei dati. Il filtro accanto mostra ogni evento il cui indirizzo di destinazione è stato nascosto da una regola di mascheramento.
- **Cosa è successo dopo** dice che la richiesta è arrivata da un indirizzo nascosto da una regola di mascheramento, e **Campagne** raggruppa queste richieste in una riga a sé.
- Un caso i cui eventi hanno perso tutti il loro indirizzo lo dice nel suo **Piano di risposta**: invece di bloccare l'indirizzo, ti dice di trovarlo nei log del tuo bilanciatore di carico o del tuo firewall e di bloccarlo lì, con **Apri le regole di mascheramento**.
- **Panoramica** nomina la regola che nasconde gli indirizzi letti da Eventi di sicurezza, anche lì con **Apri le regole di mascheramento**.

Una regola che applica l'hash conserva l'indirizzo per Eventi di sicurezza, così l'evento lo nomina, a meno che il suo token non abbia più di 30 giorni o sia stato creato prima che i token avessero una chiave: vedi [Mascherare i dati sensibili](/docs/telemetry/drop-filters-and-scrub-rules#mascherare-i-dati-sensibili). Per trovare questi eventi, cerca `@oneuptime.request.client_address_hidden:scrub-rule`. Ciò che la regola ha lasciato al posto dell'indirizzo, come `[REDACTED]`, si trova in `oneuptime.request.client_address_scrubbed`. Per una destinazione, cerca `@oneuptime.target_address_hidden:scrub-rule`.

Una regola di rilevamento che conta per indirizzo dovrebbe contare per `principalIp` o `targetIp`, come fanno le regole della Libreria di regole, perché questi campi nominano l'indirizzo dietro il token di una regola che applica l'hash. Il campo indirizzo proprio di un formato, come `openstack.audit.initiator_address` o `asa.src_ip`, contiene solo un indirizzo scritto dal log, quindi resta vuoto ovunque una regola di mascheramento ne abbia nascosto uno.

Una regola che cancella o maschera un utente lo nasconde allo stesso modo: ovunque l'evento nominerebbe l'utente, **Utente di origine** o **Utente di destinazione** dice che una regola di mascheramento l'ha nascosto. Dove Eventi di sicurezza legge un utente, una regola che applica l'hash conserva l'utente per lui: il campo `enduser.id` o `user.id` di una richiesta, l'utente di una chiamata di IA e l'utente che una riga di log nomina, come il principal di un log di audit del cloud. Così l'evento nomina l'utente dietro il token, un caso che lo riguarda nomina l'account e un playbook può agire su di esso come su qualsiasi altro utente. Ciò che la regola ha lasciato si trova in `oneuptime.principal_user_hashed_as` o in `oneuptime.target_user_hashed_as`, per trovare l'utente nei tuoi log e nelle tue tracce, che contengono solo il token. Un token per cui non è conservato alcun utente, come uno creato prima che i token avessero una chiave, resta l'utente dell'evento: le regole lo contano come un solo account e nessun playbook agisce su di esso. Un caso in cui tutti gli eventi hanno l'utente nascosto lo dice nel suo **Piano di risposta**: invece di sospendere l'account, ti dice di trovarlo nei log del tuo provider di identità o della tua app, con **Apri le regole di mascheramento**.

Il pannello dell'evento lo indica sotto l'utente che nomina in **Utente di origine** e **Utente di destinazione**: «Sottoposto a hash nei tuoi log come …», oppure «Sottoposto a hash nelle tue tracce come …» per un utente letto dalle tue tracce, dove … è il token. Il token è un link che lo cerca nei tuoi log o nelle tue tracce, da un giorno prima dell'evento a un giorno dopo, nel campo da cui è stato letto l'utente: il corpo di una riga di log o uno dei suoi attributi, oppure un attributo di uno span, come `user.id` o l'utente di una chiamata di IA. Quel campo si trova in `oneuptime.principal_user_hashed_field` o `oneuptime.target_user_hashed_field`. Un utente cancellato su richiesta mostra invece **Cancellata su richiesta** e l'evento mostra il suo token: vedi [Cancellare una persona](#cancellare-una-persona).

## Esplorare gli eventi di sicurezza

**Eventi** è un esploratore di telemetria come quelli di log e tracce: un grafico degli eventi della finestra per gravità, una barra laterale di facet, l'elenco e un pannello con ogni campo e attributo dell'evento che apri. La finestra, i filtri e la ricerca stanno tutti nell'URL, così una vista filtrata si può condividere e sopravvive a un ricaricamento.

### Ricerca

La barra di ricerca parla la stessa lingua degli altri esploratori di telemetria (vedi [Sintassi di ricerca](/docs/telemetry/search-syntax)):

| Sintassi | Significa | Esempio |
| --- | --- | --- |
| testo libero | Il messaggio lo contiene | `failed logon` |
| `"quoted phrase"` | Tenere unite le parole | `"brute force"` |
| `<field>:<value>` | Un campo tipizzato | `severity:Critical` |
| `@<attribute>:<value>` | Un attributo di origine | `@threat.matched:true` |
| `-<filter>` | Non questo | `-severity:Informational` |
| `<field>:(a OR b)` | Uno qualsiasi di questi valori | `severity:(High OR Critical)` |
| `<field>:a*` | `*` è qualsiasi testo, `?` un carattere | `host:web-*` |
| `@<attribute>:*` | L'attributo è presente | `@threat.indicator_id:*` |
| `@<attribute>:~text` | L'attributo contiene il testo | `@finding_info.title:~ransom` |
| `<field>:%<watchlist>%` | Il campo è in un [elenco di controllo](#elenchi-di-controllo) | `user:%vip_users%` |

Un campo è un nome breve (`severity`, `class`, `category`, `activity`, `status`, `vendor`, `product`, `rule`, `user`, `host`, `ip`, `targetuser`, `targethost`, `targetip`, `processname`, `commandline`, `parentprocessname`, `observable`, `tactic`, `technique`, `requestoutcome`, `trace`, `session`) oppure il nome proprio del campo, come `severityName` o `principalHost`. Qualsiasi altro nome viene letto come attributo di origine. `observable:<value>` trova ogni evento che menziona un valore, da qualunque lato dell'attività si trovasse.

### Facet

La barra laterale conta gli eventi della finestra per **Origine**, **Gravità**, **Esito della richiesta**, **Classe di eventi**, **Categoria**, **Attività**, **Stato**, **Fornitore**, **Prodotto**, **Regola di rilevamento**, **Utente di origine**, **Host di origine**, **Processo** e **Processo padre**. Fai clic su un valore per tenere solo i suoi eventi, o sul segno meno accanto per escluderli. Fai di nuovo clic per annullare. Il grafico e ogni conteggio descrivono esattamente gli eventi dell'elenco.

### Cosa è successo dopo

Un evento letto da una riga di log scritta all'interno di una richiesta tracciata viene seguito dentro quella richiesta. Il suo pannello dice fin dove è arrivata la richiesta (**Rifiutato**, **App raggiunta**, **In errore** o **Database raggiunto**), chi l'ha inviata, e rimanda alla sua traccia, alla sua eccezione, al replay della sessione e alla riga di log stessa. Anche una riga di log, una traccia e un'eccezione che fanno parte di un attacco lo dicono nelle proprie pagine.

### Un file sensibile che il tuo sito ha servito

Una richiesta di un file che contiene segreti, come `/.env`, `/.git/config`, `/.aws/credentials` o una copia di `wp-config.php`, è una fuga di dati quando il tuo sito le ha risposto con il file stesso: chi l'ha chiesto ne possiede le password, le chiavi e i token. Un'app a pagina singola risponde a ogni percorso che non ha con la propria pagina e un 200, quindi un 200 da solo non lo dice mai. OneUptime legge cosa conteneva la risposta:

- Un tipo che non è una pagina web, come `text/plain` o `application/octet-stream`: il file stesso.
- Una pagina web, o JSON per un file che non è JSON: una pagina propria del tuo sito.
- Nulla al suo interno: non è stato preso nulla.
- Una dimensione e nessun tipo, come la registra il log di accesso di un server web: il file stesso quando nessun altro percorso ha ricevuto quella dimensione e il tuo sito risponde 404 ai percorsi che non ha, e una pagina propria del tuo sito quando due percorsi diversi hanno ricevuto una risposta della stessa dimensione. Una richiesta senza nulla accanto, come il `/.env` isolato di uno scanner, viene giudicata in base a ciò che il tuo sito ha risposto nell'ultimo giorno. Quando nulla lo indica, la richiesta non è un evento.

Un file servito è Critico, e la regola **Sensitive file served** della Libreria di regole apre un caso su di esso, con i passi per rimuovere il file e ruotare ciò che contiene. Ognuna di queste richieste conta anche per **Scanning for sensitive files**, comprese quelle a cui ha risposto un'app a pagina singola. Una pagina di amministrazione che il tuo sito serve, come quella di WordPress, non è mai una di queste, e un `wp-config.php` che WordPress ha eseguito è una pagina propria del tuo sito. Gli eventi del firewall di Cloudflare non dicono cosa ha inviato il tuo server di origine, quindi una richiesta che Cloudflare ha lasciato passare conta solo come scansione. Il pannello di un evento dice cosa ha inviato il tuo sito sotto **Cosa è successo dopo**. Un progetto che ha attivato le regole consigliate prima che **Sensitive file served** ne facesse parte, e che esegue tutte le altre, l'ha ricevuta con l'aggiornamento, e **Panoramica** lo dice.

### Campaigns

**Campagne** elenca ogni indirizzo che ha inviato richieste di attacco come una sola riga, con i tipi di attacco, gli strumenti e le richieste che ha inviato, e quante sono passate. Prima vengono gli indirizzi le cui richieste hanno raggiunto la tua app. Una riga che la tua blocklist contiene già dice fino a quando è bloccata o sottoposta a verifica, e nomina l'intervallo o la rete che la contiene.

Per bloccare più attaccanti insieme, seleziona le loro righe e premi **Blocca indirizzi**. Un'unica finestra elenca ogni indirizzo che blocca e ognuno che esclude, con il motivo: già bloccato, uno dei tuoi o uno protetto, uno che un utente con accesso effettuato ha usato negli ultimi 30 giorni, o uno che OneUptime non ha potuto verificare. Blocca per 24 ore a meno che tu non scelga un'altra durata, oppure sottopone a verifica con **Verifica invece**, e ogni blocco finisce nella tua [blocklist](/docs/telemetry/security-cases#blocklist) come tuo.

**Raggruppa per rete** mette gli indirizzi di una stessa rete su una sola riga: per il suo ASN dove gli eventi della tua connessione [Cloudflare](/docs/integrations/cloudflare) ne indicano uno, altrimenti per il suo /24 in IPv4 o il suo /48 in IPv6. La riga di un ASN elenca gli intervalli da cui hanno inviato i suoi indirizzi. **Sottoponi questa rete a verifica** dice cosa farà, dove e per quanto tempo prima di farlo: 24 ore a meno che tu non scelga un'altra durata, e il gradino successivo della scala per una rete già sottoposta a verifica in precedenza. Cloudflare tiene un intervallo nella sua lista di verifica, e un ASN come IP Access Rule, che ogni piano ha. **Visualizza richieste** sulla riga di una rete apre in **Eventi** ciò che ha inviato: per un ASN, tramite l'ASN che riportano i suoi eventi Cloudflare, e per un intervallo, come ricerca dei suoi indirizzi, ad esempio `ip:203.0.113.*`, che puoi modificare.

- Una rete che contiene un indirizzo che un utente con accesso effettuato ha usato negli ultimi 30 giorni, o uno dei tuoi, non viene mai sottoposta a verifica, e la finestra dice chi o cosa.
- Un intervallo più ampio di un /24 (un /48 per IPv6), e un intero ASN, richiedono un Amministratore della sicurezza, un Amministratore del progetto o un Proprietario del progetto. La riga di un ASN offre anche ciascuno dei suoi intervalli, che chiunque possa bloccare può sottoporre a verifica.
- Quando OneUptime non può sapere chi usa una rete, perché è un intero ASN o perché una regola di mascheramento nasconde gli indirizzi dei client, solo un Amministratore della sicurezza, un Amministratore del progetto o un Proprietario del progetto può sottoporla a verifica, dopo aver spuntato di esserne consapevole.
- Nulla viene bloccato o sottoposto a verifica finché Eventi di sicurezza è disattivato sul server.

### Correla

**Correla** disegna gli eventi intorno a un host, un utente o un indirizzo IP: le loro classi di eventi intorno a ciò che hai cercato, marcate con la gravità peggiore, e gli altri valori visti negli stessi eventi sull'anello esterno. Fai clic su una classe per elencarne gli eventi, o su un valore per correlare su di esso. Ogni observable nel pannello di un evento in **Eventi** apre **Correla** su di esso.

## Cacce

Una caccia è una ricerca sui tuoi eventi di sicurezza salvata con un nome: il testo della barra di ricerca, i filtri della barra laterale e fin dove guarda indietro. Riaprila con un clic, eseguila secondo una pianificazione che avvisa le persone quando trova qualcosa, e conserva su un caso gli eventi che trova.

### Salvare una ricerca come caccia

In **Eventi**, cerca e filtra finché l'elenco mostra ciò che cerchi, poi apri **Cacce** nella barra degli strumenti e scegli **Salva come caccia**. Dalle un nome, scegli se viene eseguita secondo una pianificazione, e si apre la sua pagina. **Eventi → Cacce** elenca le cacce del progetto, ciascuna con la sua ricerca, ogni quanto viene eseguita, chi avvisa e cosa ha trovato la sua ultima esecuzione; **Crea: Caccia** lì prende la ricerca come la scriveresti in **Eventi**. Un progetto conserva fino a 200 cacce. Una ricerca può leggere un [elenco di controllo](#elenchi-di-controllo), come fa `user:%vip_users%`, e una caccia che legge un elenco che il progetto non ha viene rifiutata al salvataggio.

La pagina di una caccia è la sua ricerca, aperta nell'esploratore degli eventi. Cambia lì la ricerca o i filtri, e l'intestazione della caccia offre **Salva modifiche** e **Annulla modifiche**. **Modifica** cambia il suo nome, la sua ricerca, fin dove guarda indietro, la sua pianificazione e chi avvisa, e **Elimina caccia** è nel suo menu. Da Membro della sicurezza in su si possono salvare, modificare ed eliminare cacce, e un Visualizzatore della sicurezza può aprirle.

Una caccia salvata con filtri dalla barra laterale di Eventi li mostra in **Modifica** sotto **Filtri**, come li disegna Eventi, ciascuno con una x per toglierlo. Aggiungi filtri sulla pagina della caccia, dalla barra laterale.

### Partire dalla libreria di cacce

**Eventi → Libreria di cacce** elenca cacce pronte per ciò che i team di sicurezza cercano più spesso, come gli accessi non riusciti, PowerShell codificato, l'account root di AWS e le shell aperte nei pod Kubernetes. Ciascuna mostra cosa trova, la sua ricerca come la scriveresti in **Eventi** e se arrivano gli eventi che legge, come fa la **Libreria di regole** per le sue regole. Restringile per **Categoria di caccia**, **Dati** e **Stato**, oppure cercale.

**Provalo** apre la ricerca in **Eventi**, sulla finestra della caccia, e non salva nulla. **Aggiungi** la salva subito come una delle cacce del progetto, con nome e descrizione nella tua lingua e senza pianificazione, come ogni nuova caccia. Poi indica **Aggiunto**, e **Apri** la apre, dove puoi darle una pianificazione.

### Eseguire una caccia secondo una pianificazione

| Pianificazione | Viene eseguita |
| --- | --- |
| **Non pianificata** | Solo quando la apri |
| **Ogni ora**, **Ogni 6 ore**, **Ogni giorno**, **Ogni settimana** | Da sola, con quella frequenza |

Una caccia pianificata avvisa le persone e i team che scegli in **Notifica**: almeno uno, e al massimo 50 in tutto. Ogni esecuzione:

- legge gli eventi arrivati dopo l'esecuzione precedente, fino a due minuti fa, in qualunque momento siano avvenuti, così ogni evento viene cercato una volta, anche uno che arriva in ritardo. La prima esecuzione legge dal momento in cui è stata impostata la pianificazione o è stata cambiata la ricerca l'ultima volta, e dopo un'interruzione un'esecuzione recupera al massimo un giorno in più del suo intervallo. Un evento che arriva più di un giorno dopo essere avvenuto viene conservato e si può cercare, ma nessuna esecuzione lo conta.
- conta gli eventi che la sua ricerca trova lì, esattamente come **Eventi** li elencherebbe, leggendo solo ciò che può leggere la persona con cui viene eseguita.
- quando trova eventi, avvisa le persone che la caccia nomina, e i membri dei team che nomina, che possono leggere le cacce e gli eventi di sicurezza.

Un'esecuzione non apre alcun caso e non solleva alcun avviso: scrivi ciò che deve aprire casi come una [regola di rilevamento](#regole-di-rilevamento). Un'esecuzione la cui ricerca impiega troppo tempo, o che non può leggere gli eventi, ne dice il motivo sulla caccia e viene ritentata entro un'ora, da dove si era fermata.

Una caccia pianificata viene eseguita con la persona che per ultima ha impostato la sua pianificazione, cambiato la sua ricerca o l'ha salvata con **Modifica**. Una chiave API non può impostare una pianificazione. Quando quella persona lascia il progetto o non può più leggere gli eventi di sicurezza, la caccia lo segnala: apri **Modifica** e salvala per eseguirla a tuo nome.

### Cronologia delle esecuzioni

Ogni esecuzione pianificata viene conservata per 90 giorni. **Cronologia delle esecuzioni**, alla fine della riga che dice cosa hanno trovato le esecuzioni di una caccia, le elenca dalla più recente: quando è stata eseguita ciascuna e quando sono arrivati gli eventi che ha cercato, poi quanti ne ha trovati, con **Mostrali** per aprire esattamente quegli eventi sulla pagina della caccia; che non ha trovato nulla; oppure perché non è stata eseguita. Chi può aprire una caccia può leggerne le esecuzioni.

### Chi viene avvisato

La notifica **Una caccia ha trovato eventi di sicurezza** nomina la caccia e la sua ricerca, quanti eventi ha trovato la sua esecuzione e quando sono arrivati, nel tuo fuso orario e nel formato dell'ora che hai scelto nel [tuo profilo](/docs/introduction/your-account#modificare-i-tuoi-dati), e rimanda alla pagina della caccia esattamente su quegli eventi: il filtro **Arrivati** sul giorno che li precede, che puoi togliere per vedere tutto il resto di quel periodo; non contiene alcuna parola degli eventi. Tutti la ricevono via email e push, e ne scelgono i canali in **Impostazioni utente → Impostazioni notifiche**. Come le altre email di routine, può essere trattenuta in un [riepilogo email](/docs/emails/notification-rollup).

Per pubblicare su Slack, Microsoft Teams, Mattermost o Matrix ciò che trovano le cacce, aggiungi una regola a **Regole delle cacce** in **Prodotti → Eventi di sicurezza → Area di lavoro → Slack** (o **Microsoft Teams**, **Mattermost** o **Matrix**), sotto le regole che pubblicano i [casi di sicurezza](/docs/telemetry/security-cases#pubblicare-nei-canali-di-slack-microsoft-teams-mattermost-e-matrix). Una regola indica i canali in cui pubblicare (e, in Microsoft Teams, le chat) e, se vuoi, le cacce a cui si applica, per **Nome della caccia**: un nome che è il tuo testo, lo contiene, inizia o finisce con esso. Ogni volta che un'esecuzione pianificata trova eventi, pubblica la caccia, la sua ricerca, quanti eventi e quando, con un link a essi, e nessuna delle parole proprie di un evento. Una regola delle cacce la configura un ruolo che può configurare playbook di sicurezza, come Proprietario del progetto, Amministratore del progetto o Amministratore della sicurezza.

### Conservare eventi su un caso

Seleziona eventi in **Eventi** o nella pagina di una caccia e scegli **Azioni di massa → Aggiungi al caso**, oppure apri un evento e scegli **Aggiungi al caso**. Scegli un caso aperto per numero o titolo. Fino a 100 eventi alla volta.

OneUptime rilegge ogni evento come te e lo conserva com'era nella pagina **Prove** del caso, così il caso continua a mostrarlo quando la conservazione dell'evento termina. Un evento che non puoi leggere non viene conservato, e uno che il caso conserva già resta com'è. Un evento trovato da una caccia nomina la caccia, e **Visualizza evento** lo apre com'è stato conservato.

Le cacce hanno la stessa API REST del resto di OneUptime, in `/security-hunt`, e `POST /security-case-evidence/add-events` conserva eventi su un caso. Le esecuzioni di una caccia si leggono in `/security-hunt-run`. Vedi il [riferimento API](/docs/api-reference/api-reference).

## Regole di rilevamento

Una regola di rilevamento è una regola [Sigma](https://sigmahq.io/), un formato YAML aperto per descrivere attività sospette, che OneUptime esegue secondo una pianificazione sui tuoi eventi, o su ogni evento appena arriva. Quando corrisponde, apre un [caso](/docs/telemetry/security-cases) o si aggiunge a uno già aperto, apre un avviso, facoltativamente un incidente, e scrive un Detection Finding negli eventi. La **Libreria di regole** offre regole pronte da cui partire.

```mermaid title="Come scatta una regola di rilevamento"
flowchart TB
    tick["Ogni minuto: regole il<br/>cui intervallo è scaduto"] --> query["Eventi dall'ultima<br/>esecuzione della regola"]
    query --> count["Contati per valore del<br/>campo di raggruppamento"]
    count --> check{"Il conteggio raggiunge<br/>la soglia?"}
    check -->|"Sì"| fire["Un caso, un avviso,<br/>un incidente facoltativo<br/>e un Detection Finding"]
    check -->|"No"| wait["Niente, fino alla<br/>prossima esecuzione"]
```

### Creare una regola

:::steps
1. Apri **Prodotti → Eventi di sicurezza → Rilevamenti → Regole di rilevamento** e fai clic su **Crea: Regola di rilevamento**.
2. In **Regola Sigma**, incolla lo YAML della regola in **Regola Sigma (YAML)**. Viene analizzato al salvataggio, così un errore compare nel modulo.
3. Il **Nome** si compila dal `title` della regola: scrivici sopra per chiamarla in un altro modo. Una nuova regola gira; **Abilitato** è nel suo modulo di modifica.
4. In **In caso di corrispondenza**, lascia attivo **Apri un caso in caso di corrispondenza** per raggruppare le sue corrispondenze in casi, in base al valore per cui raggruppa la regola.
5. In **Avvisi e incidenti**, scegli cos'altro genera una corrispondenza: **Crea un avviso** (predefinito), **Dichiara un incidente**, **Entrambi** o **Nessuno dei due**, con una **Gravità avviso** o una **Gravità incidente** facoltativa.
6. **Altri campi** contiene la **Descrizione**, **Scrivi un Detection Finding in caso di corrispondenza** (attivo), **Esegui in tempo reale** (disattivo), il modo in cui si contano le corrispondenze e i **Passaggi di risposta**: cosa fare quando la regola apre un caso, ciascun passaggio sotto la parte che scegli del Piano di risposta del caso, al massimo 10. Trascina un passaggio dalla sua maniglia, oppure usa **Sposta su** e **Sposta giù**: il piano del caso mostra i passaggi di ogni parte nell'ordine che gli dai. Vedi [Impostazioni di valutazione](#impostazioni-di-valutazione).
:::

Una prima regola, che corrisponde agli accessi falliti da fuori `10.x.x.x`:

```yaml title="failed-logon-burst.yml"
title: Failed logon burst
description: Repeated authentication failures from one source.
level: high
tags:
  - attack.t1110
  - attack.ta0006
detection:
  selection:
    className: Authentication
    statusName: Failure
  filter_internal:
    principalIp|startswith: '10.'
  condition: selection and not filter_internal
```

### Cosa può esprimere una regola

OneUptime esegue il nucleo booleano di Sigma:

- Le selezioni sono mappe di campi (ogni campo deve corrispondere; una lista di valori corrisponde a uno qualsiasi) o liste di parole chiave, che corrispondono in qualsiasi punto del messaggio.
- Le condizioni combinano le selezioni con `and`, `or`, `not` e parentesi, oppure con `1 of selection_*`, `all of selection_*`, `any of them` e `all of them`.
- Modificatori di campo: `contains`, `startswith`, `endswith`, `all`, `re`, `cased`, `gt`, `gte`, `lt`, `lte`, `cidr`, `exists`, `windash` e `expand`, che legge un [elenco di controllo](#elenchi-di-controllo). Il testo si confronta senza distinguere maiuscole e minuscole, a meno che tu non aggiunga `cased`. Un campo che contiene più valori, come `observables`, corrisponde quando uno di essi corrisponde.
- Un campo è un campo tipizzato (`principalUser`), una grafia Sigma comune di uno di essi (`CommandLine`, `src_ip`, `Hostname`) o qualsiasi chiave di attributo, scritta come nell'evento (`threat.matched`).
- `Image` e `CommandLine` leggono il processo di cui parla l'evento, quello avviato nell'avvio di un processo (`processPath`, `processCommandLine`), e `ParentImage` e `ParentCommandLine` il processo che lo ha avviato (`parentProcessPath`, `parentProcessCommandLine`). `principalProcess` è il processo che ha agito, che in un avvio è il processo padre.
- `level` imposta la gravità: `informational`, `low`, `medium`, `high` o `critical`, e `medium` se manca. Gli ID ATT&CK in `tags` (`attack.t1110`, `attack.ta0006`) compilano i campi MITRE della risultanza.

Le aggregazioni come `| count() by principalIp > 5` vengono rifiutate al salvataggio: usa invece una [regola di correlazione](#regole-di-correlazione), oppure **Campo di raggruppamento** e **Soglia di corrispondenze**. `logsource` è solo informativo e non restringe nulla: metti quel filtro in una selezione, come `className: Authentication`. Un `timeframe` viene ignorato, perché la finestra la fissa l'intervallo della regola.

### Regole di correlazione

Una [correlazione Sigma](https://sigmahq.io/docs/meta/correlations.html) scatta su più eventi insieme invece che su uno solo. Incollala in **Regola Sigma (YAML)** con le regole che legge, come documenti YAML separati da `---`, oppure indica regole che il progetto ha già con il loro `name` o `id` Sigma. La **Libreria di regole** ne ha di pronte, come accessi falliti seguiti da uno riuscito.

| Tipo | Scatta quando | Mostrato come |
| --- | --- | --- |
| `event_count` | Un gruppo raggiunge un numero di eventi entro il `timespan` | Numero di eventi |
| `value_count` | Un gruppo mostra un numero di valori diversi di un campo entro il `timespan` | Valori distinti |
| `temporal` | Ogni regola corrisponde per lo stesso gruppo entro il `timespan`, in qualsiasi ordine | Eventi insieme |
| `temporal_ordered` | Le regole corrispondono nel loro ordine per lo stesso gruppo entro il `timespan` | Sequence |
| `new_value` | Un gruppo mostra un valore di un campo che non ha mostrato entro il `timespan` | First seen |

```yaml title="failed-then-success.yml"
title: Failed sign-ins, then a success from the same address
level: high
correlation:
  type: temporal_ordered
  rules:
    - failed_sign_ins
    - successful_sign_in
  group-by:
    - principalIp
  timespan: 10m
---
title: Five failed sign-ins
name: failed_sign_ins
correlation:
  type: event_count
  rules:
    - failed_sign_in
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 5
---
title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection
```

- Un gruppo è il valore dei campi di `group-by`, come un indirizzo. I conteggi sono mobili: una raffica che due esecuzioni si dividono viene comunque contata per intero nel suo `timespan`, che dura al massimo 24 ore.
- `new_value` è un tipo proprio di OneUptime, perché Sigma non ha una correlazione «visto per la prima volta»: confronta con fino a 30 giorni di storico. `value_sum`, `value_avg`, `value_percentile` e `value_median` vengono rifiutati al salvataggio.
- La colonna **Tipo** di **Regole di rilevamento** indica il genere di ogni regola, e il modulo dice in una frase che cosa cerca la regola.

### Impostazioni di valutazione

| Campo | Cosa fa |
| --- | --- |
| **Intervallo di valutazione (minuti)** | Ogni quanto gira la regola: minuti interi, da 1 a 1440. Il modulo di una nuova regola parte da 5. In tempo reale, la durata delle finestre che legge una regola che conta. |
| **Esegui in tempo reale** | Disattivo su una nuova regola. Se attivo, la regola controlla ogni evento appena arriva invece che a ogni intervallo; vedi [Regole in tempo reale](#regole-in-tempo-reale). |
| **Campo di raggruppamento** | Facoltativo. Le corrispondenze che condividono il valore di questo campo, come `principalHost`, vengono contate, avvisate e deduplicate insieme: un avviso per host invece di centinaia. |
| **Campo di conteggio distinto** | Facoltativo. Conta i valori diversi di questo campo invece degli eventi corrispondenti. I valori vuoti non contano. |
| **Soglia di corrispondenze** | Un gruppo scatta solo quando il suo conteggio raggiunge questo numero in una finestra dell'intervallo della regola: da 1 a 1000000, e 1 scatta a qualsiasi corrispondenza. |

Il raggruppamento e il conteggio distinto accettano gli stessi nomi di campo della regola. Con essi, la soglia dice «tanti, dalla stessa cosa, in una finestra», senza un monitor sopra:

| Obiettivo | Group By Field | Distinct Count Field | Soglia |
| --- | --- | --- | --- |
| Avvisare a qualsiasi corrispondenza | Vuoto | Vuoto | 1 |
| Un avviso per host | `principalHost` | Vuoto | 1 |
| Forza bruta: 5 accessi falliti da un IP | `principalIp` | Vuoto | 5 |
| Password spraying: un IP che fallisce su 5 account diversi | `principalIp` | `principalUser` | 5 |
| Scansione di porte: un IP che raggiunge 20 porte diverse | `principalIp` | `targetPort` | 20 |

Una regola con un **Campo di raggruppamento** che ha bisogno di più di un evento in un gruppo, tramite una soglia superiore a 1 o un **Campo di conteggio distinto**, esclude gli eventi che non hanno un valore per il suo campo: contati, si sommerebbero tutti come un unico valore, ogni accesso fallito senza indirizzo come un unico indirizzo IP. Una regola che si attiva su ogni evento continua ad attivarsi per loro. **Regole di rilevamento** indica sotto il nome di una regola quanti degli eventi corrispondenti dell'ultimo giorno non ha potuto contare, e la riga apre il perché: quanti non avevano un valore, e quanti di questi ha nascosto una regola di mascheramento, con **Apri le regole di mascheramento**. Una regola che non ha potuto contare nulla di ciò che ha trovato non può attivarsi, e il suo **Stato** indica **Richiede attenzione**. **Esegui su eventi passati** dice lo stesso per il periodo che legge.

### Quando gira una regola

OneUptime controlla ogni minuto quali regole abilitate hanno superato il loro intervallo dall'ultima esecuzione. Ogni esecuzione legge gli eventi arrivati a OneUptime tra l'esecuzione precedente e due minuti fa, in qualunque momento siano avvenuti, poi va avanti. I due minuti lasciano tempo agli eventi ancora in scrittura:

- Una regola che conta e una correlazione contano in finestre lunghe quanto l'intervallo, una dopo l'altra secondo l'orologio: con un intervallo di 10 minuti, errori alle 09:58 e alle 10:01 cadono in finestre diverse e vengono contati separatamente, quindi lascia margine quando scegli una soglia.
- Dopo un'interruzione, come un worker fermo o una regola riattivata, l'esecuzione successiva copre l'intera interruzione, fino alle ultime 24 ore.
- Finché gli eventi arrivati attendono di essere salvati, per esempio mentre ClickHouse non accetta nuovi dati, le regole leggono solo ciò che è arrivato prima del più vecchio di essi e riprendono da lì quando è salvato, così nessuno va perso. Attendono fino a un'ora un server in ritardo mentre un altro salva, e fino a un giorno mentre nessuno lo fa. Poi proseguono, e l'**Ultimo errore** della regola dice per un giorno quale periodo non è stato letto del tutto. I controlli di threat intel, le cacce, l'inoltro e i controlli dei tuoi log, delle tue tracce e dei tuoi flussi di rete attendono allo stesso modo.
- Un'esecuzione che non riesce, ad esempio perché dura troppo o non può scrivere un caso, un avviso o un incidente, lascia la regola dov'era: il suo **Stato** indica **Esecuzione non riuscita**, e viene riprovata al prossimo intervallo, o entro un'ora se il suo intervallo è più lungo. L'esecuzione che riesce legge tutto ciò che è arrivato dall'ultima riuscita, per quanto lontana, un giorno alla volta. Ogni corrispondenza apre il suo caso, il suo avviso e il suo incidente una sola volta, per quanto spesso l'esecuzione venga rifatta. Ciò che dopo tre o più esecuzioni non si può ancora scrivere viene abbandonato, così la regola va avanti, e il suo **Ultimo errore** dice per un giorno che cosa manca.
- Un evento che arriva in ritardo viene letto comunque, una volta, dall'esecuzione successiva, e contato nella finestra in cui è avvenuto: un gruppo scatta quando la sua finestra raggiunge il conteggio, e al massimo una volta per finestra. Uno che arriva più di un giorno dopo essere avvenuto viene salvato ed è ricercabile, ma le esecuzioni della regola non lo leggono; **Esegui su eventi passati** sì. È voluto, così un caricamento di dati storici non apre avvisi sul passato: quando qualcuno è arrivato così tardi negli ultimi 7 giorni, un avviso sopra le regole dice quanti, da quali fonti e quando sono accaduti, e apre **Esegui su eventi passati** su quel periodo.
- Ogni gruppo che raggiunge la soglia diventa un Detection Finding, fino a 10.000 per esecuzione. Avvisi, incidenti e casi si aprono per i 100 con i conteggi più alti; gli altri condividono un caso sulla regola, e l'**Ultimo errore** della regola dice quanti gruppi hanno corrisposto.

### Regole in tempo reale

Qualsiasi regola, tranne una con il modificatore `re`, può girare in tempo reale invece che al suo intervallo: attiva **Esegui in tempo reale**, in **Altri campi** del passo **In caso di corrispondenza**. Ogni evento che OneUptime riceve, da qualsiasi fonte, viene allora controllato con la regola appena arriva:

- Una regola che scatta su un solo evento, con una **Soglia di corrispondenze** di 1 e senza **Campo di conteggio distinto**, apre il suo caso, il suo avviso e il suo risultato in pochi secondi a ogni corrispondenza, e non ha intervallo.
- Una regola che conta e una correlazione contano nelle finestre che legge la loro pianificazione: una dopo l'altra secondo l'orologio, ciascuna lunga quanto l'**Intervallo di valutazione (minuti)**. Un gruppo scatta nel momento in cui la sua finestra raggiunge il conteggio, anche quando l'evento che lo completa arriva in ritardo, e al massimo una volta per finestra, così una raffica che continua scatta di nuovo nella successiva. Il `timespan` di una correlazione continua a scorrere da una finestra all'altra.
- Un progetto esegue al massimo 50 regole in tempo reale, perché ogni evento viene controllato con ciascuna.
- In **Regole di rilevamento**, lo **Stato** di una regola in tempo reale dice **Tempo reale**, e così la sua colonna dell'intervallo, dopo l'intervallo per una regola che conta. Un controllo che non riesce, o non può scrivere ciò che ha trovato, compare nel suo **Ultimo errore**, come per un'esecuzione, e viene ritentato per circa 40 minuti.
- Una volta attivata, la regola legge prima ciò che è arrivato dalla sua ultima esecuzione, così nulla resta tra la pianificazione e il tempo reale. Disattivata, torna al suo intervallo, da due minuti prima.
- Disattivata e riattivata, una regola in tempo reale legge prima il tempo in cui era spenta, fino alle ultime 24 ore, come fa una regola pianificata.
- Eccezioni ed elenchi di controllo si applicano come a qualsiasi regola, e **Esegui su eventi passati** la legge come qualsiasi altra.

### Gravità

Il `level` di una regola è la gravità delle sue risultanze: `informational`, `low`, `medium`, `high` e `critical` diventano Informational, Low, Medium, High e Critical. I suoi avvisi e incidenti prendono una delle gravità del tuo progetto, in quest'ordine:

1. La **Gravità avviso** (o **Gravità incidente**) della regola, se impostata.
2. La tua gravità che prende il nome dal livello, come High, a prescindere da maiuscole e minuscole.
3. Per rango: le regole `critical` e `high` prendono la tua gravità più alta, le altre la più bassa.

> [!TIP]
> Dai alle tue gravità di avviso i nomi dei livelli Sigma (Critical, High, Medium, Low, Informational), e ogni regola finisce su quella giusta senza un'impostazione per regola.

### Avvisi e risultanze

Ogni gruppo che scatta apre un avviso intitolato `[Detection] <rule name> — <group value>`, oppure `[Detection] <rule name>` per una regola senza campo di raggruppamento. Finché è aperto, altre corrispondenze di quel gruppo non ne aprono un altro. Una regola vede solo corrispondenze e non può capire che un attacco è finito, quindi i suoi avvisi restano aperti finché qualcuno non li risolve.

Un Detection Finding è un evento di sicurezza di classe `Detection Finding` (classe OCSF 2004) del prodotto `OneUptime Detections`, con i tag MITRE della regola, il valore del gruppo per primo in `observables` e questi attributi:

| Attributo | Valore |
| --- | --- |
| `oneuptime.detection.rule_id` | L'ID della regola che è scattata |
| `oneuptime.detection.rule_name` | Il nome della regola |
| `oneuptime.detection.match_count` | Quanti eventi ci sono dietro la risultanza |
| `oneuptime.detection.distinct_count` | Quanti valori diversi ci sono dietro, per una regola con conteggio distinto |
| `oneuptime.detection.group_value` | Il valore del gruppo, per una regola con campo di raggruppamento |
| `oneuptime.detection.sigma_id` | L'`id` proprio della regola Sigma |

Le risultanze sono eventi normali: cercale in **Eventi** e fai pivot su di esse in **Correla**. Per provare una nuova regola in silenzio, disattiva ogni azione tranne la risultanza finché non ti fidi di lei.

### Eccezioni

Un'eccezione è qualcosa che una regola salta perché te lo aspetti, come uno scanner di vulnerabilità, un job di backup notturno o un penetration test pianificato. Mette a tacere la regola per quella sola cosa senza spegnerla, e le altre corrispondenze della regola scattano ancora. Ogni eccezione è elencata in **Prodotti → Eventi di sicurezza → Rilevamenti → Eccezioni delle regole**: aggiungine una lì con **Aggiungi: Eccezione della regola**, con **Aggiungi eccezione** nella riga di una regola, oppure con **Aggiungi eccezione** nella riga di un rilevamento di un caso, che parte dalla regola del rilevamento e da ciò per cui è scattato.

| Cosa salta la regola | Con cosa corrisponde |
| --- | --- |
| **Un'entità** | Un utente, un host o un indirizzo IP, ovunque un evento lo nomini: come chi ha agito (`principalUser`, `principalHost`, `principalIp`), come chi ha subito l'azione (`targetUser`, `targetHost`, `targetIp`), o tra i suoi `observables` |
| **Un valore** | Il valore di un campo, con il campo nominato come lo nomina una regola: `processName`, `principalUser` o una chiave di attributo come `http.user_agent` |
| **Una finestra temporale** | Ogni evento da **Inizia il** a **Termina il**, a non più di 30 giorni di distanza |

- I valori corrispondono senza badare a maiuscole e minuscole, e `*` sta per qualunque sequenza di caratteri: `svc-*` salta ogni account di servizio, e `*.lab.example.com` ogni host di un dominio. Un indirizzo IP può essere un intervallo, come `10.20.0.0/16`. Un valore fatto solo di `*` viene rifiutato: per fermare una regola, spegnila.
- Gli eventi del log di audit di OneUptime stesso nominano una chiave API di progetto in `principalUser` come `api-key:` seguito dal suo ID, quindi due chiavi con lo stesso nome sono due attori, e nessun playbook propone una chiave come utente da sospendere. Il nome della chiave resta nel messaggio dell'evento e in `audit.api_key_name`. Un'eccezione per il nome di una chiave, come utente o come valore di `principalUser`, salta ancora ogni chiave con quel nome, e una per `api-key:` seguito dall'ID della chiave salta solo quella chiave.
- Ogni eccezione dice perché nel suo **Motivo**, che vede chiunque legga l'elenco, e conserva chi l'ha aggiunta e quando. Un'entità o un valore può avere una data in **Scade il**, dopo la quale la regola lo vede di nuovo; una finestra temporale finisce da sé.
- **Stato** dice a che punto è ciascuna: **Attivo**, **In arrivo** per una finestra non ancora iniziata, **Scaduto** o **Terminato**. Sotto il nome di una regola in **Regole di rilevamento**, una riga conta le sue eccezioni attive, e **Visualizza eccezioni** nella riga della regola apre l'elenco filtrato su di essa.
- Gli eventi saltati vengono tolti prima che la regola conti qualcosa, quindi non contano mai per la sua **Soglia di corrispondenze** e non aprono casi, avvisi, incidenti né risultanze. Le eccezioni valgono per ogni esecuzione della regola, correlazioni comprese, e per **Esegui su eventi passati**, ma mai per un attacco di prova, che verifica che gli eventi arrivino.
- Una regola ha al massimo 100 eccezioni. Chi può modificare le regole di rilevamento le aggiunge, le cambia e le rimuove, ogni ruolo Security può leggerle, e ogni modifica resta nel log di audit del progetto.

### Elenchi di controllo

Un elenco di controllo è un elenco che il tuo team gestisce una volta sola e che ogni regola può leggere, come utenti VIP, host critici, hash di file malevoli noti o gli indirizzi da cui gli amministratori possono accedere. Ogni elenco si trova in **Prodotti → Eventi di sicurezza → Rilevamenti → Elenchi di controllo**: creane uno lì con **Crea: Elenco di controllo**, che chiede il suo nome e cosa contiene, oppure aggiungine uno comune da **Inizia con un elenco comune**. La pagina di un elenco mostra i suoi valori, e **Usa questo elenco** dà una selezione che legge l'elenco, da copiare in una regola, e la ricerca che lo legge in **Eventi** o in una caccia.

Una regola legge un elenco con `expand` e il nome dell'elenco tra due segni `%`. Questa regola scatta quando un amministratore accede da un indirizzo che non è nell'elenco consentito:

```yaml title="admin-sign-in-from-outside.yml"
title: Admin sign-in from outside the allowed addresses
detection:
  admin_sign_in:
    className: Authentication
    principalUser|expand: '%admins%'
  allowed:
    principalIp|expand: '%admin_addresses%'
  condition: admin_sign_in and not allowed
level: high
```

- Un elenco contiene utenti, host, indirizzi IP, hash di file, domini, URL, processi o altri valori, scelti alla sua creazione. Un valore corrisponde senza badare a maiuscole e minuscole, e `*` sta per qualunque sequenza di caratteri: `svc-*` corrisponde a ogni account di servizio. Un elenco di indirizzi IP accetta anche intervalli, come `10.20.0.0/16`, e un elenco di hash di file accetta hash MD5, SHA-1, SHA-256 e SHA-512.
- Aggiungi i valori uno alla volta con **Aggiungi: Valore**, o molti insieme con **Importa valori**: incollali, oppure scegli un file `.txt` o `.csv`, un valore per riga, con una nota facoltativa dopo una virgola. **Aggiungi all'elenco** tiene i valori già presenti, e **Sostituisci l'elenco** rimuove quelli che l'importazione non contiene.
- Un valore può avere uno **Scade il**: da quel momento nessuna regola, monitor, caccia o ricerca lo legge, e OneUptime lo toglie dall'elenco entro un minuto. Lasciato vuoto, resta finché qualcuno non lo rimuove.
- **Esporta valori** scarica i valori di un elenco in un file CSV con le colonne `value`, `note` ed `expires`, che **Importa valori** rilegge. Un file la cui prima riga nomina queste colonne dà a ogni valore la sua nota e quando scade: una data come `2026-12-31`, oppure una data e un'ora in UTC.
- Un elenco può invece essere letto da un file a un indirizzo https, di nuovo **Ogni ora**, **Ogni 6 ore** od **Ogni giorno**: scegli **Un file a un indirizzo** in **Altri campi** quando lo crei. Ogni lettura rende l'elenco ciò che il file contiene, letto come lo legge un'importazione. Una lettura che non riesce non cambia alcun valore e la pagina dell'elenco dice perché, e **Leggi ora** lo legge subito.
- Invece di gestire valori, un elenco di indirizzi IP, hash di file, domini o URL può seguire un feed di threat intel: i suoi valori sono allora gli indicatori attivi del feed del tipo dell'elenco, aggiornati man mano che il feed viene letto.
- `expand` si usa da solo, perché sono i valori dell'elenco a dire come corrispondono. Un campo che contiene più valori, come `observables`, corrisponde quando uno di essi è nell'elenco. **Letto da** nomina le regole, i monitor Security Events e le cacce che leggono ogni elenco, e sotto lo YAML di una regola il suo modulo nomina gli elenchi che la regola legge.
- Una regola nomina un elenco senza badare a maiuscole e minuscole. Una regola, un monitor o una caccia che nomina un elenco che il progetto non ha viene rifiutato al salvataggio, e un elenco che uno di loro legge non può essere rinominato né eliminato finché qualcosa lo legge.
- Una modifica a un elenco raggiunge ogni regola che lo legge alla prossima esecuzione della regola. Anche le regole di correlazione e **Esegui su eventi passati** leggono gli elenchi.
- Un monitor Eventi di sicurezza legge gli elenchi nel suo **Filtra per elenchi di controllo**, e una ricerca in **Eventi** o in una caccia ne legge uno come `user:%vip_users%`. Un segno meno davanti, come in `-ip:%admin_addresses%`, tiene gli eventi il cui campo non è nell'elenco.
- Un elenco contiene al massimo 5.000 valori, di cui al massimo 100 con `*` e 100 intervalli, e un progetto ha al massimo 200 elenchi: per un elenco più lungo, segui un feed di threat intel. Chi può creare, modificare o eliminare le regole di rilevamento può fare lo stesso con gli elenchi, e chi può modificare le regole di rilevamento aggiunge, cambia e rimuove i loro valori. Ogni ruolo Security può leggerli, e ogni modifica resta nel log di audit del progetto.

### Esegui su eventi passati

**Esegui su eventi passati** mostra cosa avrebbe trovato una regola se fosse stata in esecuzione, senza aprire, inviare o scrivere nulla. Si trova nella riga di una regola, per la regola così come è salvata, e sotto **Regola Sigma (YAML)** nel modulo della regola, per la regola così come è lì, prima che tu la salvi. Scegli **Ultime 24 ore**, **Ultimi 7 giorni** o **Ultimi 30 giorni**.

- Una regola viene contata come la contano le sue esecuzioni: in finestre lunghe quanto il suo **Intervallo di valutazione (minuti)**, e un gruppo scatta in una finestra quando il suo conteggio lì raggiunge la **Soglia di corrispondenze**. Una correlazione viene letta sull'intero periodo, ed elenca i gruppi con cui avrebbe corrisposto, ognuno con ciò che è successo.
- La risposta dice quante volte la regola sarebbe scattata, quante volte al giorno, per quanti utenti, host o indirizzi, e quanti eventi hanno corrisposto. Sono elencati i 50 gruppi che sono scattati di più, ognuno con i suoi eventi e l'ultima volta che è scattato.
- Le eccezioni di una regola salvata si applicano, e la risposta dice quanti eventi hanno saltato e quanti scatti hanno evitato. Una regola che non sarebbe scattata dice quanto ci è andata vicino: quanti eventi hanno corrisposto, e la soglia che nessun gruppo ha raggiunto in una finestra.
- Una regola che scatterebbe più di 20 volte al giorno scatta più di quanto una persona possa esaminare, e la risposta lo dice, con modi per renderla più silenziosa.
- Legge solo le fonti che puoi leggere. Un'esecuzione che dura più di 45 secondi viene fermata e lo dice: scegli un periodo più breve.

## Monitor di eventi di sicurezza

Un monitor di eventi di sicurezza conta gli eventi che corrispondono ai suoi filtri su una finestra mobile e applica al conteggio i soliti criteri dei monitor: cambia lo stato del monitor, apre avvisi o incidenti e chiama la reperibilità. Creane uno in **Monitor → Crea monitor**, con **Eventi di sicurezza** come tipo; viene elencato lì insieme agli altri tuoi monitor.

Il suo modulo mostra **Monitor events that include this text**, **Monitor Security Events for (time)**, **Event Severity** e **Classe di eventi**. **Filtra per servizio**, **Filtra per attributi** e **Filtra per elenchi di controllo** aspettano in **Altri campi**, la cui intestazione mostra quelli che un monitor usa. **Filtra per elenchi di controllo** tiene gli eventi il cui campo è, o non è, in uno dei tuoi [elenchi di controllo](#elenchi-di-controllo). I suoi criteri controllano **Numero di eventi di sicurezza**.

Un evento conta da quando arriva, per tutta la durata della finestra, anche se si è verificato prima. Uno che arriva più di un giorno dopo essersi verificato non viene contato. Una connessione importa in una volta gli eventi di diversi minuti a ogni interrogazione: per avvisare su un numero di eventi, o quando non ne arrivano, scegli una finestra lunga almeno quanto il suo intervallo.

| | Regola di rilevamento | Monitor di eventi di sicurezza |
| --- | --- | --- |
| Corrisponde a | Una regola Sigma | Filtri su gravità, classe, messaggio, servizio, attributi ed elenchi di controllo |
| Finestra | Una dopo l'altra, una per esecuzione | Mobile: dagli ultimi 5 secondi alle ultime 24 ore |
| Conta per gruppo | Sì, con **Campo di raggruppamento** | No: un unico conteggio per tutto ciò che corrisponde |
| Apre | Avvisi, incidenti e risultanze | Uno stato, avvisi e incidenti |
| Si ripristina | No: gli avvisi restano aperti finché non vengono risolti | Sì: lo stato torna quando torna il conteggio |

Scrivi il rilevamento vero e proprio come regola, con la sua soglia. Usa un monitor quando vuoi una finestra mobile, uno stato che si ripristina da solo, una pagina di stato o politiche di reperibilità diverse per criterio.

### Sorveglia i tuoi rilevamenti

Le risultanze sono eventi, quindi un monitor può sorvegliare le regole stesse:

- Tempeste: un monitor sulla classe `Detection Finding`, che conta ogni risultanza. Venti regole diverse che scattano in un'ora sono un segnale che nessuna regola da sola può vedere.
- Cambi di ritmo: filtra sul `oneuptime.detection.rule_id` di una regola. Una regola che scatta ogni settimana e all'improvviso cinquanta volte l'ora richiede un'altra risposta.
- Silenzio: risultanze che scendono a zero, quando di solito ne vedi alcune, di solito significano che un'origine ha smesso di inviare. Usa un criterio che controlla un conteggio sotto un numero.

L'azione **Crea monitor** nella riga di una regola apre un nuovo monitor già configurato così: la classe `Detection Finding`, l'ID della regola (mai il suo nome, che una ridenominazione cambierebbe) e l'ultima ora. Un monitor così conta le risultanze, una per gruppo per esecuzione, non gli eventi che ci sono dietro. Per richiedere un numero di eventi prima che scatti qualcosa, usa la **Soglia di corrispondenze** della regola.

## Intelligence sulle minacce

**Threat Intel** si abbona a feed STIX/TAXII di indirizzi IP, domini, URL, indirizzi email e hash di file malevoli noti. Gli eventi che ne menzionano uno vengono marcati all'arrivo con attributi `threat.*`, su cui regole e monitor possono filtrare, e ogni minuto gli eventi recenti vengono confrontati con i feed, aprendo avvisi e risultanze come fa una regola. Vedi [Intelligence sulle minacce](/docs/telemetry/threat-intelligence).

## Conservazione e fatturazione

Gli eventi di sicurezza vengono fatturati per GB acquisito, come il resto della tua telemetria, e conservati secondo la tua conservazione della telemetria: la **Conservazione predefinita (giorni)** del progetto, in **Impostazioni del progetto → Telemetria e APM → Conservazione dei dati**, oppure una conservazione impostata sul servizio di telemetria a cui appartengono. Quando la conservazione di un evento termina, l'evento viene eliminato.

Tutto ciò che in Eventi di sicurezza legge eventi passati legge solo gli eventi ancora conservati, e dice quando gliene servirebbero di più:

- Una regola **Visto per la prima volta** il cui intervallo supera la conservazione degli eventi decide che un valore è nuovo in base ai giorni conservati: con un intervallo di 30 giorni e 15 giorni conservati, i suoi avvisi e casi dicono `First awsRegion in 15 days`, e un valore visto l'ultima volta 20 giorni fa risulta nuovo. La sua riga mostra **Richiede attenzione**, e **Visualizza errore** dice cosa cambiare. Il modulo della regola e i dettagli di una regola nella libreria delle regole lo dicono prima che venga salvata o aggiunta. Un conteggio o una sequenza la cui finestra supera la conservazione degli eventi conta solo quelli.
- **Esegui su eventi passati** su un periodo che inizia prima degli eventi conservati dice che gli eventi di sicurezza vengono conservati per 15 giorni, quindi è risalito di 15 giorni, e ciò che non ha trovato vale solo per quei giorni. Un evento avvenuto prima ma arrivato in ritardo resta conservato, e viene ancora letto. Una regola **Visto per la prima volta** dice quanta parte dei 30 giorni prima del periodo ha potuto vedere.
- Una caccia il cui **Intervallo di tempo** supera la conservazione degli eventi non trova nulla di più vecchio, e il suo modulo lo dice.

**Impostazioni del progetto → Telemetria e APM → Conservazione dei dati** elenca le regole attive che guardano più indietro della sua **Conservazione predefinita (giorni)**. Per coprirle, conserva gli eventi più a lungo, con **Modifica conservazione** sotto una regola, oppure accorcia l'intervallo di una regola a ciò che è conservato. OneUptime conserva 15 giorni se non lo cambi, perché la conservazione stabilisce quanto costa la tua telemetria e per quanto tempo vengono conservati i dati personali negli eventi, come indirizzi e nomi utente. Una nuova conservazione si applica agli eventi che arrivano da quel momento, quindi le regole vedono più indietro man mano che quegli eventi invecchiano.

## Cancellare una persona

Quando qualcuno ti chiede di cancellare i suoi dati, ad esempio ai sensi dell'articolo 17 del GDPR, cancellalo in **Eventi di sicurezza → Impostazioni → Richieste di cancellazione**. Seleziona **Cancella persona** e inserisci il suo ID utente o indirizzo email come lo contenevano i tuoi log prima che la tua regola di pulizia Hash lo nascondesse, oppure il token che un evento mostra al suo posto. Un indirizzo email viene cancellato anche in minuscolo. Aggiungi un tuo riferimento in **Riferimento**, come il numero di ticket della richiesta, mai il nome della persona.

Cosa fa la richiesta:

- Entro un minuto, la persona non viene più nominata. Da quel momento il vault degli utenti rifiuta i suoi token, quindi nessun evento, caso o playbook la nomina più, anche quando un evento successivo porta lo stesso token: quell'evento mantiene il token come utente, come per ogni token senza un utente conservato. Conservare un token che ritorna nominerebbe di nuovo la persona, ed è proprio ciò che ti ha chiesto di interrompere.
- Entro pochi minuti, elimina le voci del vault che la riguardano e rimette il token al suo posto negli eventi che la nominavano tramite il vault: **Utente di origine**, **Utente di destinazione**, gli osservabili e gli attributi. Fa lo stesso nei Detection Finding che una regola di rilevamento o un feed di threat intel ha scritto su di lei, nel loro messaggio, nei loro osservabili e nei loro attributi, e contrassegna ciascuno di questi finding con `oneuptime.finding_user_erased`. La toglie dai titoli, dalle entità e dagli eventi conservati di casi e rilevamenti, e dal rischio delle entità, anche dove una correlazione la unisce a un altro valore, come `alice@example.com / 203.0.113.7`.
- Cambiano anche le impronte di ciò che la nominava. Una regola di rilevamento o un feed di threat intel calcola l'impronta del valore per cui raggruppa, come un utente, con una chiave del tuo progetto, quindi nessuno può ricavare un'impronta da un'ipotesi. Le impronte della persona, nell'ID evento di un Detection Finding, nei rilevamenti e negli avvisi e negli incidenti aperti da un rilevamento, diventano quelle del token: l'impronta che una regola calcola alla sua prossima corrispondenza con la persona, così un avviso aperto continua a raggruppare quelle corrispondenze. Questo vale anche per una correlazione che non scrive Detection Finding e non apre casi: la cancellazione ricava i suoi valori dai titoli degli avvisi e degli incidenti che ha aperto, e dal rischio delle altre entità del suo gruppo, e conserva solo quelli comprovati dalle loro impronte.
- Quando un feed di threat intel elenca l'indirizzo email della persona, niente di ciò che OneUptime ha scritto sulla corrispondenza rimanda più all'indicatore del feed. Nel Detection Finding, negli eventi che corrispondevano al feed, nel rilevamento e nel caso, e nell'avviso o nell'incidente aperto dalla corrispondenza, l'ID dell'indicatore diventa `[INDICATOR:…]`, un'impronta del token, e il nome e la confidenza dell'indicatore scompaiono: `(email-addr, confidence 80)` diventa `(email-addr)`. In un feed piccolo i cui pochi indirizzi hanno ciascuno una confidenza propria, la sola confidenza potrebbe ricondurre a un indirizzo, e così una sua fascia, quindi non se ne conserva nessuna. Per lo stesso motivo il Detection Finding e il rilevamento prendono la gravità che ha una corrispondenza su un indicatore senza confidenza, **Medio**, qualunque fosse quella che la confidenza dell'indicatore aveva dato loro. Il feed e il tipo dell'indicatore restano. Gli eventi perdono anche l'indirizzo che corrispondeva al feed, `threat.indicator_value`, che riceve il token.
- Ciò che quella confidenza decideva viene ricalcolato come se l'indicatore non ne avesse, dove nessuno lo ha impostato a mano. Un caso aperto dalla corrispondenza prende la priorità più urgente che danno ora i suoi rilevamenti, la priorità con cui le persone ne sono state avvisate non è mai più urgente di quella, e i suoi obiettivi di risposta non ancora raggiunti né mancati si spostano come li sposta un cambio di priorità. Un avviso o un incidente aperto dalla corrispondenza prende la gravità che riceve una corrispondenza senza confidenza, la riga che lo ha annunciato dice quella, e i suoi promemoria e le scadenze SLA di un incidente la seguono. Nessuno viene allertato o avvisato di nuovo: non si esegue nessuna policy di reperibilità e non si pubblica nulla. Una riga nella cronologia del caso, o nel feed dell'avviso o dell'incidente, dice che il valore è stato ricalcolato per una cancellazione, mai qual era. Un caso aperto da una persona, o la cui priorità è stata cambiata da una persona, da un playbook o da OneUptime AI, mantiene la sua priorità, e un avviso o un incidente la cui gravità è stata cambiata, o non è quella data dalla confidenza, mantiene la sua gravità.
- Un'esecuzione di playbook o un'azione di OneUptime AI che attende l'approvazione per agire su di lei viene ritirata, e spiega perché.

Ogni richiesta mostra il suo stato, **In coda**, **Cancellazione in corso**, **Cancellata** o **Non riuscito**, e cosa ha cambiato: le voci del vault eliminate, gli eventi e i casi che non la nominano più e le proposte ritirate. Mentre mostra **Cancellazione in corso**, una riga sotto dice a che punto è arrivata: la rimozione della persona da casi ed eventi, l'attesa che quelle modifiche vengano applicate, la lettura dei Detection Finding (quale passata, e fino all'ora di quale finding), quando inizia la verifica finale e la verifica finale stessa. La cancellazione inizia due minuti dopo l'invio della richiesta, quando nessun server OneUptime nomina più la persona, e una richiesta mostra **Cancellata** solo quando ogni modifica è stata applicata e un'ultima lettura dei Detection Finding del progetto non trova più nulla da cambiare. Quella lettura aspetta che nessun rilevamento che ha letto il nome della persona possa essere ancora in esecuzione, quindi di solito una richiesta mostra **Cancellata** circa 15 minuti dopo l'invio. Un progetto con più eventi o Detection Finding di quanti un'esecuzione ne possa leggere viene letto in più esecuzioni, ognuna delle quali riprende da dove si è fermata la precedente. Una richiesta che fallisce viene ritentata; dopo cinque tentativi mostra **Non riuscito** con il motivo, e i proprietari del progetto ricevono un'email. La persona continua a non essere nominata, e inviare di nuovo la richiesta la ritenta.

Cosa lascia:

- Ciò che hanno scritto le persone: note, note di chiusura, attività, prove, campi personalizzati e ciò che OneUptime AI ha scritto su un caso.
- Gli eventi che nominavano la persona perché i tuoi log, o un prodotto che hai collegato, la contenevano in chiaro, e i tuoi log e tracce stessi, che contengono solo il token.
- Le notifiche già inviate, i titoli e le descrizioni degli incidenti e degli avvisi aperti da un rilevamento (tranne l'ID dell'indicatore e la confidenza di un feed di threat intel), l'attività di un caso, le esportazioni, i backup e il log di audit.
- La priorità di un caso, o la gravità di un avviso o di un incidente, impostata a mano, come sopra. E la gravità di un episodio a cui l'avviso o l'incidente si è unito: la gravità di un episodio sale solo con quella dei suoi membri, e resta com'è.
- Gli indicatori propri di un feed di threat intel. Il feed continua a elencare l'indirizzo, e i suoi indicatori restano come li ha il feed. Quale feed ha corrisposto, il tipo dell'indicatore e quando restano anch'essi, quindi un feed che elenca un solo indirizzo email, o ciascuno dei suoi pochi indirizzi in un momento diverso, può ancora indicare la persona.
- Il rischio che una correlazione ha conteggiato per le altre entità del suo gruppo, quando la correlazione raggruppa anche per un valore che non comporta alcun rischio, come un processo, e non apre alcun avviso, incidente o caso. Niente di ciò che resta dice quale fosse quel valore, quindi l'impronta del gruppo resta com'era.
- In un OneUptime self-hosted il cui `ENCRYPTION_SECRET` è cambiato, i token creati prima della modifica: cancella ciascuno tramite il token che mostra un evento.

La richiesta conserva chi l'ha inviata e quando, il tuo riferimento e i token della persona, con cui il vault continua a rifiutarla. L'ID utente o l'indirizzo email, e i nomi con cui la cancellazione trova la persona, sono salvati cifrati, dove nessuna pagina, esportazione o API può leggerli, e vengono eliminati una volta completata la cancellazione; a ClickHouse vengono inviati solo i token. Le richieste non si possono modificare né eliminare: sono la tua traccia della cancellazione.

I Proprietari del progetto, gli Amministratori del progetto, gli Amministratori della sicurezza e chiunque abbia Create Security Erasure Request, come il tuo responsabile della protezione dei dati, possono inviare una richiesta, dalla pagina o tramite `/security-user-erasure-request` dell'API. Ogni ruolo di sicurezza può leggerle.

## Risoluzione dei problemi

:::details Gli eventi non compaiono
Controlla la chiave in `x-oneuptime-token` e il percorso, `/security-events/v1/ingest`. Poi controlla la finestra in **Eventi**, l'ultimo giorno a meno che tu non la cambi: un evento viene collocato al suo orario, quindi uno con un timestamp più vecchio ne resta fuori.
:::

:::details Una regola non corrisponde mai
Controlla il suo **Stato**: con **Disabilitato** la regola non viene eseguita, e con **Esecuzione non riuscita**, **Visualizza errore** nella sua riga mostra il motivo. Apri un evento che ti aspettavi corrispondesse e confrontalo con la regola, campo per campo: un valore semplice deve essere uguale all'intero campo, quindi usa `contains` o `*` per una parte. Un attributo si nomina come nell'evento (`threat.matched`, non `attributes.threat.matched`). Con una soglia maggiore di 1, le corrispondenze devono cadere in una sola esecuzione, o in una sola finestra per una regola in tempo reale.
:::

:::details Esegui in tempo reale non si attiva
La regola legge un'espressione regolare, in sé o in una regola che legge la sua correlazione, e il modulo lo dice: usa `contains`, `startswith` o `endswith` al posto di `re`. Un progetto esegue al massimo 50 regole in tempo reale: disattivalo prima su un'altra regola.
:::

:::details Una regola in tempo reale che conta è scattata una sola volta per una lunga raffica
Scatta nel momento in cui un gruppo raggiunge il suo conteggio in una finestra, e al massimo una volta per finestra: gli eventi successivi nella stessa finestra non formano un nuovo rilevamento. Se la raffica continua, la finestra successiva scatta di nuovo. Con la sua pianificazione sarebbe scattata anch'essa una volta per quella finestra, qualche minuto dopo.
:::

:::details Una regola ha corrisposto, ma non si è aperto nessun avviso
**Avvisi e incidenti** è impostato su **Dichiara un incidente** o **Nessuno dei due**, oppure è ancora aperto un avviso per la stessa regola e lo stesso valore di gruppo, e le corrispondenze successive confluiscono in esso. Un progetto ha bisogno di almeno una gravità di avviso perché le regole aprano avvisi.
:::

:::details Una regola apre troppi avvisi
Ogni valore del **Campo di raggruppamento** riceve il proprio avviso: raggruppa per qualcosa di più ampio, alza la soglia o aggiungi un conteggio distinto. Se ti interessa il ritmo più di ogni corrispondenza, imposta **Avvisi e incidenti** su **Nessuno dei due** e metti un monitor sulle risultanze della regola.
:::

:::details Una regola scatta per qualcosa che ti aspetti
Aggiungi un'eccezione invece di spegnere la regola: **Aggiungi eccezione** nella riga del rilevamento del suo caso parte dalla regola e da ciò per cui è scattata. Per cambiare la regola stessa, **Esegui su eventi passati** sotto il suo YAML mostra cosa avrebbe trovato la modifica prima che tu salvi.
:::

:::details Un'eccezione non salta ciò che dovrebbe
Controlla il suo **Stato** in **Eccezioni delle regole**: un'eccezione nello stato **Scaduto** non salta nulla, e una finestra temporale salta solo gli eventi tra i suoi due orari. Un'entità viene cercata come chi ha agito, come chi ha subito l'azione e tra gli `observables` dell'evento; per saltare un valore di un altro campo, aggiungi un'eccezione **Un valore** che nomini quel campo. Senza `*`, un valore deve essere uguale all'intero campo: `svc-*` salta `svc-backup`, e `svc-` no.
:::

:::details Una regola che legge un elenco di controllo non corrisponde
Apri l'elenco e controlla i suoi valori: un valore senza `*` deve essere uguale all'intero campo, senza badare a maiuscole e minuscole, e un elenco che segue un feed di threat intel contiene solo gli indicatori attivi del feed del suo tipo. Controlla che la regola legga il campo che i tuoi eventi riempiono: **Usa questo elenco** parte dal campo in cui di solito si trova un elenco del suo tipo. Una modifica a un elenco raggiunge una regola alla sua prossima esecuzione.
:::

:::details Un elenco di controllo non si può rinominare né eliminare
Alcune regole, monitor o cacce lo leggono ancora per nome, e il messaggio li nomina. Cambia il nome in essi, o togli l'elenco da essi, poi rinominalo o eliminalo.
:::

:::details Un elenco letto da un indirizzo mostra un errore
La sua pagina dice perché in **Letto da un indirizzo**, con ciò che l'indirizzo ha risposto, e l'elenco mantiene i valori della sua ultima lettura riuscita. L'indirizzo deve iniziare con `https`, rispondere da internet senza accesso e scaricare un file di testo o CSV di al massimo 4 MB, non una pagina web. Correggilo in **Modifica**, poi scegli **Leggi ora**.
:::

:::details Eseguire una regola su eventi passati non trova nulla
Legge solo il periodo che scegli e le fonti che puoi leggere. Quando degli eventi hanno corrisposto ma nessun gruppo ha raggiunto la **Soglia di corrispondenze** in una finestra, la risposta dice quanti hanno corrisposto: abbassa la soglia, oppure conta su un **Intervallo di valutazione (minuti)** più lungo.
:::

## Passaggi successivi

:::cards
- [Intelligence sulle minacce](/docs/telemetry/threat-intelligence): Confronta i tuoi eventi con feed STIX/TAXII.
- [Casi di sicurezza e playbook](/docs/telemetry/security-cases): Gestisci ciò che trovano le tue regole, e rispondi con i playbook.
- [Google SecOps](/docs/integrations/google-secops): Porta dentro i rilevamenti e gli eventi di Chronicle.
- [Sintassi di ricerca](/docs/telemetry/search-syntax): Tutto ciò che capisce la barra di ricerca.
- [Riferimento dei permessi](/docs/permissions/reference): I ruoli di sicurezza, e cosa può fare ciascuno.
:::

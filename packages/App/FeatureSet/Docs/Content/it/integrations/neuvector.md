# NeuVector

Ricevi gli avvisi runtime sui container e i report di scansione CVE di [NeuVector](https://open-docs.neuvector.com/) (SUSE Security) in Eventi di sicurezza di OneUptime mentre si verificano, collega i rilevamenti ai cluster e ai nodi Kubernetes che monitori e metti in quarantena i container compromessi dai Playbook di sicurezza. Il webhook JSON di NeuVector invia gli eventi in uscita tramite HTTPS a una connessione NeuVector usando HTTP Basic Auth, quindi non viene eseguita alcuna interrogazione e il tuo controller non ha mai bisogno di accesso Internet in entrata, a meno che tu non attivi la quarantena dei container.

:::cards
- [Configurare la connessione](#configurare-la-connessione): Crea una connessione NeuVector, configura il suo webhook JSON e associa le Response Rules.
- [Cosa viene ricevuto](#cosa-viene-ricevuto): Come minacce, incidenti, violazioni, report CVE e rilevamenti di conformità di NeuVector vengono mappati a eventi OCSF e Rischio delle entità.
- [Mettere in quarantena i container con i playbook](#mettere-in-quarantena-i-container-con-i-playbook): Isola container e pod Kubernetes compromessi con approvazione, Entità protette e rilascio con un clic.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Cosa significa ogni errore e come risolverlo.
:::

## Come funziona

```mermaid title="Da un evento NeuVector a un caso di sicurezza e alla quarantena"
flowchart TB
    nv["NeuVector genera un<br/>avviso o un report CVE"] --> rule["Una Response Rule<br/>attiva oneuptime"]
    rule --> ingest["POST a OneUptime<br/>con Basic Auth"]
    ingest --> event["Salvato in OCSF,<br/>legato al cluster"]
    event --> play["Apre un caso o aggiorna<br/>il Rischio delle entità"]
```

Le Response Rules di NeuVector inviano gli eventi di sicurezza corrispondenti e i report di scansione CVE tramite un webhook JSON all'endpoint di acquisizione di Eventi di sicurezza di OneUptime (`/security-events/v1/ingest?connection=<id>&format=neuvector`). Poiché i webhook di NeuVector si autenticano con HTTP Basic Auth anziché con intestazioni personalizzate, OneUptime accetta il nome utente `oneuptime` con la tua chiave di acquisizione telemetrica del server come password, mantenendo il segreto fuori dall'URL.

- Minacce runtime, incidenti, violazioni delle policy di rete ed eventi negati di admission control vengono salvati come eventi [OCSF](https://schema.ocsf.io/) Detection Finding (classe `2004`) e aprono casi a partire dal livello **Apri casi da** della connessione.
- I report di scansione CVE (`Container.Scan.Report`, `Host.Scan.Report`, `Registry.Scan.Report`, `Platform.Scan.Report`) vengono salvati come eventi Vulnerability Finding (classe `2002`). Non aprono un caso rumoroso a ogni scansione; aggiungono invece punti di rischio una volta per tipo di report al **Rischio delle entità** del nodo interessato, così le CVE ad alta gravità si combinano con gli avvisi runtime per aprire un caso quando il rischio supera la tua soglia.
- Le violazioni di conformità vengono salvate come eventi Compliance Finding (classe `2003`) e alimentano **Rischio delle entità** allo stesso modo.
- Gli eventi `Container.Quarantined` e `Container.Unquarantined` vengono salvati come eventi Informational e non aprono mai casi, evitando cicli di retroazione quando OneUptime mette in quarantena un workload.

## Prima di iniziare

- In OneUptime, il ruolo Proprietario del progetto, Amministratore del progetto o Amministratore della sicurezza. I ruoli Membro della sicurezza e Visualizzatore della sicurezza vedono le connessioni, ma non possono modificarle.
- NeuVector 5.x (documentato su NeuVector v5.7.0) con accesso a `Settings > Configuration > Webhooks` e `Policy > Response Rules`.
- HTTPS in uscita dal controller NeuVector verso la tua installazione OneUptime.
- Per mettere in quarantena i container anche dai playbook: OneUptime in grado di raggiungere l'API REST del controller NeuVector (di solito sulla porta `10443`) e una chiave API NeuVector (o un account utente) con permessi per visualizzare e mettere in quarantena i workload.

## Configurare la connessione

:::steps
### Aggiungere la connessione in OneUptime

Apri **Prodotti → Eventi di sicurezza → Connessioni** (`/dashboard/{projectId}/security-events/connections`), fai clic su **Aggiungi connessione**, scegli **NeuVector** e fai clic su **Avanti**. Per ricevere solo avvisi e report CVE, lascia vuote tutte le impostazioni del controller; per abilitare la quarantena dei container, compila le impostazioni del controller riportate sotto.

### Provarla prima di salvare

Fai clic su **Prova queste impostazioni** in **Testa prima di salvare**. Senza un URL del controller impostato, il test conferma la modalità solo push senza effettuare richieste in uscita. Con un URL del controller impostato, OneUptime verifica connettività, convalida TLS, autenticazione e accesso in lettura ai workload. Fai clic su **Avanti**, dai alla connessione un **Nome** nel passaggio **Avvisi**, scegli **Apri casi da** e salva.

### Aggiungere il webhook JSON in NeuVector

Salvare la connessione apre **Invia avvisi** (che puoi riaprire dalla riga della connessione). Scegli una chiave di acquisizione del server, poi nella console NeuVector apri `Settings > Configuration > Webhooks`, fai clic su `Add`, attiva `Use Basic Auth` e inserisci:

| Campo NeuVector | Valore |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | La tua chiave di acquisizione telemetrica del server OneUptime |

### Associare le Response Rules

Apri `Policy > Response Rules` e aggiungi regole le cui `Actions` includano `webhook` verso `oneuptime`:

- Regola `Security Event`: corrisponde a minacce runtime, incidenti di processo/file/privilegi e violazioni delle policy di rete.
- Regola `CVE Report` (facoltativa): inoltra i report di scansione delle vulnerabilità di container, host, registry e piattaforma.

Appena scatta un evento corrispondente, **Invia avvisi** segnala l'ora di arrivo e collega direttamente a **Visualizza avvisi**.
:::

| Impostazione | Cosa inserire |
| --- | --- |
| **URL del controller** | Solo per mettere in quarantena i container: dove OneUptime raggiunge l'API REST del controller NeuVector tramite `https` (di solito porta `10443`), ad esempio `https://neuvector-controller.example.com:10443`. |
| **Nome utente** | In **Altri campi**, facoltativo: solo quando si accede con un account utente NeuVector invece di una chiave API. Richiede un ruolo autorizzato a mettere in quarantena i workload. |
| **Chiave API** | Solo per mettere in quarantena i container: una chiave API NeuVector nel formato `name:secret` con permessi per visualizzare e mettere in quarantena i workload. Consigliata rispetto a nome utente e password; cifrata a riposo e mai restituita dall'API. |
| **Password** | In **Altri campi**, facoltativo: la password dell'account utente NeuVector sopra indicato, quando non si utilizza una chiave API. Cifrata a riposo e mai restituita dall'API. |
| **Certificato della CA** | In **Altri campi**, facoltativo: il certificato della CA del tuo cluster o della tua CA privata in formato PEM quando ha firmato il certificato del controller. OneUptime verifica il certificato TLS del controller rispetto a esso e non salta mai la verifica TLS. |

## Cosa viene ricevuto

Ogni evento NeuVector viene salvato con fornitore e prodotto `NeuVector` e mappato in OCSF:

| Payload NeuVector | Classe OCSF | Apre casi | Alimenta Rischio delle entità |
| --- | --- | --- | --- |
| Minacce (`threat_id`, IPS/WAF/DLP) | Detection Finding (`2004`) | Da **Apri casi da** | Sì |
| Incidenti runtime (processi, privilegi, file, tunnel, pacchetti) | Detection Finding (`2004`) | Da **Apri casi da** | Sì |
| Violazioni delle policy di rete (`policy_action`) | Detection Finding (`2004`) | Da **Apri casi da** | Sì |
| Admission Control (`Denied`, `Violation`) | Detection Finding (`2004`) | Da **Apri casi da** | Sì |
| Report di scansione CVE (`*.Scan.Report`) | Vulnerability Finding (`2002`) | Tramite soglia di Rischio delle entità | Sì (una volta per tipo di report) |
| Violazioni di conformità (`Compliance.*.Violation`, CIS) | Compliance Finding (`2003`) | Tramite soglia di Rischio delle entità | Sì (una volta per tipo di controllo) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding (`2004`, Informational) | Mai | No |
| `Exposure.Report` (se inoltrato tramite syslog JSON) | Network Activity (`4001`, Informational) | Mai | No |

Ogni evento si ricollega all'infrastruttura che OneUptime monitora già:

- `host_name` compila **Host di origine** e **Host di destinazione**, collegandosi direttamente a **Host**, **Nodi Kubernetes** e **Rischio delle entità** di OneUptime.
- `cluster_name` viene salvato negli observable e in `k8s.cluster.name`, collegandosi al tuo **Cluster Kubernetes** e a qualsiasi **Incidente** che lo riguarda.
- I workload di container e pod vengono allegati come entità **Container** nel formato `<namespace>/<workload_name>` (o `<workload_name>` per i container standalone), così i casi vengono raggruppati per singolo pod compromesso anziché unire pod non correlati sullo stesso nodo.
- Gli ID CVE critici e alti dei report di scansione vengono salvati negli attributi `neuvector.cve.*` e negli observable, così puoi cercare qualsiasi CVE su tutti i cluster.

## Mettere in quarantena i container con i playbook

Quando la tua connessione NeuVector dispone di un **URL del controller** e delle credenziali configurate, i Playbook di sicurezza possono isolare e rilasciare i container compromessi:

- **Metti in quarantena il container in NeuVector** — risolve l'entità **Container** del caso in NeuVector e chiama `PATCH /v1/workload/{id}` con `{"config": {"quarantine": true}}`, bloccando tutto il traffico di rete da e verso quel pod. Poiché è un'azione invasiva, attende l'approvazione per impostazione predefinita.
- **Rilascia il container in NeuVector** — revoca la quarantena (`{"config": {"quarantine": false}}`), disponibile anche come annullamento **Rilascia** con un clic direttamente nell'esecuzione del playbook.

Comportamenti di sicurezza importanti:

- **Solo container e pod:** l'API REST di NeuVector mette in quarantena i workload di container e pod, non i nodi worker Kubernetes né gli host Linux. Gli avvisi relativi solo agli host non vengono mai inviati alla quarantena di NeuVector.
- **Risoluzione del pod container:** in Kubernetes, NeuVector accetta la quarantena solo sul pod container (`share_ns_with` vuoto). Se l'ID di un container punta a un container applicativo figlio, OneUptime segue automaticamente `share_ns_with` per mettere in quarantena il pod container.
- **Protezione dalle ambiguità:** se un nome container semplice senza namespace corrisponde a più pod in esecuzione su namespace diversi, OneUptime rifiuta di tirare a indovinare e fa fallire chiaramente il passaggio anziché mettere in quarantena il pod sbagliato.
- **Entità protette:** aggiungi namespace o workload critici in **Eventi di sicurezza → Entità protette** con tipo **Container** (ad esempio `kube-system/*` o `neuvector/*`) affinché i playbook non li mettano mai in quarantena.

## Risoluzione dei problemi

| Sintomo | Causa e soluzione |
| --- | --- |
| Il webhook restituisce HTTP `401` | Verifica che `Use Basic Auth` sia attivo in NeuVector con nome utente `oneuptime` e una chiave di acquisizione telemetrica del server attiva come password. |
| Il webhook restituisce HTTP `400` | Verifica che l'URL includa `?connection=<id>&format=neuvector` copiato da **Invia avvisi** e che il campo `Type` del webhook NeuVector sia impostato su `JSON`. |
| Il test del controller fallisce con un errore di certificato non attendibile | I controller NeuVector usano spesso un certificato autofirmato o firmato da una CA del cluster sulla porta `10443`. Incolla il certificato della CA firmataria (PEM) in **Altri campi → Certificato della CA**. |
| La quarantena restituisce HTTP `401` o `403` | Verifica che la **Chiave API** sia nel formato `name:secret`, non sia scaduta e appartenga a un ruolo NeuVector autorizzato a visualizzare e mettere in quarantena i workload. |
| La quarantena segnala che il workload non può essere messo in quarantena | I pod in rete host (`hostNetwork: true`) e i container di sistema di NeuVector stesso hanno `cap_quarantine: false` in NeuVector e non possono essere messi in quarantena. |

:::details NeuVector invia i suoi avvisi, ma nessuno viene salvato
OneUptime salva ciò che NeuVector invia all'interno della stessa richiesta che lo porta, che ci siano o no worker in background: nulla viene salvato dopo. Quando non riesce a salvare un avviso, risponde `503` con `Retry-After`, e **Testa la connessione** mostra un controllo **Security event storage** fallito. Su un'installazione self-hosted, controlla che ClickHouse sia in esecuzione e che l'app possa raggiungerlo.
:::

## Prossimi passi

:::cards
- [Eventi di sicurezza](/docs/telemetry/security-events): Cerca, correla e genera avvisi su ciò che NeuVector invia.
- [Casi di sicurezza](/docs/telemetry/security-cases): Gestisci i casi che aprono i rilevamenti di NeuVector, e metti in quarantena i container dai playbook.
- [Panoramica delle integrazioni](/docs/integrations/index): Gli altri strumenti che puoi collegare.
:::

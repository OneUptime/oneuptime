# Risoluzione dei problemi

Cerca nella tabella qui sotto il messaggio che Terraform ha stampato, o ciò che hai visto succedere: ogni riga porta alla sua soluzione. Le sezioni dopo la tabella spiegano ogni errore, raggruppate secondo la loro origine.

:::cards
- [Trovare il tuo errore](#trovare-il-tuo-errore): Ogni messaggio e sintomo di questa pagina, con la sua soluzione.
- [Chiavi API, autorizzazioni e piani](#chiavi-api-autorizzazioni-e-piani): Quando OneUptime rifiuta la chiave del provider.
- [Piani che non si stabilizzano](#piani-che-non-si-stabilizzano): Modifiche che ritornano, e risorse che lasciano lo stato.
- [Connettersi a un'istanza OneUptime self-hosted](#connettersi-a-unistanza-oneuptime-self-hosted): L'indirizzo, i certificati e i proxy.
:::

## Trovare il tuo errore

| Messaggio o sintomo | Cosa fare |
| --- | --- |
| `Missing API Key` | Dai al provider la sua chiave: vedi [`Missing API Key` o `Invalid API Key`](#missing-api-key-o-invalid-api-key) |
| `Invalid API Key` | Controlla la chiave, o reimpostala per averne una nuova: vedi [`Missing API Key` o `Invalid API Key`](#missing-api-key-o-invalid-api-key) |
| `ProjectId required` | Usa una chiave API del progetto, non una chiave master: vedi [`ProjectId required`](#projectid-required) |
| `You do not have permission to create monitors` | Dai alla chiave l'autorizzazione che il messaggio nomina: vedi [Alla chiave manca un'autorizzazione](#alla-chiave-manca-unautorizzazione) |
| `API keys need the Growth plan` | Riporta il progetto al piano Growth: vedi [Pagamento richiesto](#pagamento-richiesto) |
| `402` per una risorsa o un'impostazione | Passa a un piano superiore, o lascia l'impostazione al suo valore predefinito: vedi [Pagamento richiesto](#pagamento-richiesto) |
| `This project has been blocked` | Chiedi a un amministratore principale di sbloccare il progetto: vedi [Un progetto bloccato](#un-progetto-bloccato) |
| `references records that are not in this project` | Usa l'ID di un record del tuo stesso progetto: vedi [ID di un altro progetto](#id-di-un-altro-progetto) |
| `Not Found` o `Ambiguous Match` da una sorgente dati | Correggi gli argomenti della ricerca: vedi [Ricerche che non trovano nulla o ne trovano diversi](#ricerche-che-non-trovano-nulla-o-ne-trovano-diversi) |
| `and the project requires unique names` | Dagli un nome che nessun altro del suo tipo abbia, rinomina prima l'altro, o importa il record che lo ha: vedi [Nomi che un altro record ha già](#nomi-che-un-altro-record-ha-già) |
| `There is already a team called` (un'etichetta, una policy di reperibilità, una pianificazione di reperibilità) | Dagli un nome che nessun altro del suo tipo abbia, o rinomina prima l'altro: vedi [Nomi che un altro record ha già](#nomi-che-un-altro-record-ha-già) |
| `with the same name already exists` | Dagli un nome che nessun altro del suo tipo abbia, o importa il record che lo ha: vedi [Nomi che un altro record ha già](#nomi-che-un-altro-record-ha-già) |
| `already exists` per un dominio o un nome host | Dagli un valore che nessun altro record abbia, o importa il record che lo ha: vedi [Domini e identificatori che un altro record ha già](#domini-e-identificatori-che-un-altro-record-ha-già) |
| `Cannot import non-existent remote object` | Controlla l'ID e le autorizzazioni della chiave: vedi [Importare risorse](/docs/terraform/importing-resources#risoluzione-dei-problemi) |
| `Provider produced inconsistent result after apply` | Aggiorna il provider, o scrivi il valore come lo conserva OneUptime: vedi [Risultato incoerente dopo l'apply](#risultato-incoerente-dopo-lapply) |
| Un piano crea una risorsa che non hai aggiunto | La chiave non può più leggerla, e OneUptime ha risposto `404`: restituisci alla chiave l'accesso in lettura, poi importa la risorsa con `terraform import`: vedi [Una risorsa lascia lo stato, e l'apply successivo la crea di nuovo](#una-risorsa-lascia-lo-stato-e-lapply-successivo-la-crea-di-nuovo) |
| Una `priority` o un `order` cambia dopo l'apply | Dai a ciascuno un numero che nessun altro ha: vedi [Una priorità o un ordine che si sposta](#una-priorità-o-un-ordine-che-si-sposta) |
| `Invalid Configuration for Read-Only Attribute` | Togli l'attributo dalla configurazione: vedi [Attributi di sola lettura](#attributi-di-sola-lettura) |
| `has been renamed to` | Rinomina il tipo di risorsa, con un blocco `moved`: vedi [Un tipo di risorsa rinominato](#un-tipo-di-risorsa-rinominato) |
| Un monitor creato con Terraform non mostra mai i suoi controlli | Aggiorna OneUptime: vedi [Monitor creati prima degli ID dei passaggi](#monitor-creati-prima-degli-id-dei-passaggi) |
| `must contain at least 1 elements` | Ometti l'attributo invece di lasciarlo vuoto: vedi [Valori vuoti](#valori-vuoti) |
| `Not an ID` | Fai riferimento al record invece di nominarlo: vedi [Un nome dove va un ID](#un-nome-dove-va-un-id) |
| JSON della dashboard in un file `.tf` | Scrivilo in HCL: vedi [Il JSON della dashboard](#il-json-della-dashboard) |
| `no available releases match the given constraints` | Usa un intervallo di versioni, non una sola versione esatta: vedi [Una versione mai pubblicata](#una-versione-mai-pubblicata) |
| `checksum list has unexpected SHA-256 hash` | Usa un'altra versione del provider: vedi [Una versione i cui checksum non corrispondono](#una-versione-i-cui-checksum-non-corrispondono) |
| `x509: certificate signed by unknown authority` | Dai fiducia alla tua autorità di certificazione: vedi [Certificati](#certificati) |
| `invalid character '<' looking for beginning of value` | Punta `oneuptime_url` alla tua istanza OneUptime stessa: vedi [Una pagina web al posto dell'API](#una-pagina-web-al-posto-dellapi) |
| `connection refused` o `Client.Timeout exceeded` | Controlla l'indirizzo, la rete e qualsiasi proxy: vedi [Connessioni che falliscono](#connessioni-che-falliscono) |

## Come leggere un errore

Un errore nomina il passaggio che è fallito, e il suo messaggio dice da dove viene:

```mermaid title="Da dove viene un errore"
flowchart TB
    T["La tua configurazione<br/>viene controllata:<br/>Invalid Attribute Value"] --> P["Il provider si avvia:<br/>Missing API Key"]
    P --> N["La richiesta viaggia:<br/>failed to execute request"]
    N --> O["OneUptime risponde:<br/>the OneUptime API<br/>returned status"]
```

- Un errore che arriva prima di qualsiasi richiesta, come `Invalid Attribute Value`, riguarda la tua configurazione: il provider la controlla prima di parlare con OneUptime.
- `failed to execute request` significa che la richiesta non ha mai ricevuto risposta: vedi [Connettersi a un'istanza OneUptime self-hosted](#connettersi-a-unistanza-oneuptime-self-hosted).
- `the OneUptime API returned status` è la risposta di OneUptime: lo stato e il messaggio che lo segue dicono cosa OneUptime ha rifiutato.

Il provider nomina ciò che stava facendo: `Unable to create monitor` e `Unable to update monitor` per una modifica, e `Unable to parse label response` quando legge una risorsa. Una lettura che OneUptime rifiuta viene segnalata con il riepilogo `Parse Error`, ma il messaggio che segue è la risposta di OneUptime, non un problema di analisi.

## Chiavi API, autorizzazioni e piani

### `Missing API Key` o `Invalid API Key`

`Missing API Key` ferma il provider prima che faccia qualsiasi richiesta: né `api_key` nel blocco del provider né la variabile d'ambiente `ONEUPTIME_API_KEY` sono impostate. Esporta la variabile nella shell in cui esegui Terraform, oppure passa la chiave in una variabile contrassegnata come `sensitive`.

`Invalid API Key` è la risposta di OneUptime a una chiave che non conosce: una chiave scritta male, scaduta o eliminata, oppure una di un'altra istanza OneUptime rispetto a quella a cui punta `oneuptime_url`. Confrontala con come finisce la chiave nella sua pagina in **Impostazioni del progetto → Avanzato → Chiavi API**, oppure reimpostala lì per averne una nuova.

### `ProjectId required`

Il provider ha bisogno di una chiave API del progetto che gestisce: è da lì che viene il progetto. La chiave API master di un'istanza OneUptime self-hosted non appartiene a nessun progetto, quindi ogni creazione fatta con essa fallisce con `ProjectId required`. Crea una chiave API del progetto, come in [Creare una chiave API del progetto](/docs/terraform/quick-start#creare-una-chiave-api-del-progetto), e usa quella.

### Alla chiave manca un'autorizzazione

`You do not have permission to create monitors` e i messaggi simili arrivano con lo stato `422`: la chiave non può fare quell'operazione con quel tipo di record. Nominano le autorizzazioni che la permetterebbero. Apri la pagina della chiave in **Impostazioni del progetto → Avanzato → Chiavi API** e assegnale una di esse, oppure **Amministratore del progetto**. Un'importazione richiede solo l'autorizzazione di lettura.

### Pagamento richiesto

- **402 Payment Required a ogni richiesta** — `API keys need the Growth plan...`: su OneUptime Cloud, il progetto è sotto **Growth**, e le chiavi API di un progetto - compresa quella del provider - smettono di funzionare sotto quel piano. Ogni chiamata del provider viene rifiutata, anche `terraform plan`, finché il progetto non torna su Growth; allora la stessa chiave funziona di nuovo, senza nulla da cambiare nella tua configurazione. Passa a un piano superiore in **Impostazioni del progetto → Fatturazione e fatture → Fatturazione**, oppure gestisci il progetto nella dashboard nel frattempo. Vedi [Chiavi API e SCIM sotto il loro piano](/docs/api-reference/api-reference#chiavi-api-e-scim-sotto-il-loro-piano).
- **402 Payment Required** — hai raggiunto un limite del tuo piano OneUptime, oppure la configurazione attiva un'impostazione che il tuo piano non include (una pagina di stato privata, i report via email, una dashboard pubblica, una lista di IP consentiti...), sia che `terraform apply` crei la risorsa con essa sia che la modifichi in seguito. Terraform mostra il messaggio di OneUptime così com'è. Passa a un piano superiore, oppure riduci la configurazione.

Riportare un'impostazione di questo tipo al suo valore predefinito, cioè disattivare la funzione, funziona con ogni piano, quindi una configurazione che disattiva le funzioni a pagamento si applica dopo la fine di una prova o il passaggio a un piano inferiore.

Lo stesso vale per le risorse vendute dal tuo piano che un progetto conserva dopo essere sceso di piano - provider SSO, connessioni SCIM, chiavi API, pianificazioni di reperibilità, e regole e riepiloghi di Slack e Microsoft Teams: sotto il piano (finché il progetto resta su Growth, che serve alla chiave API stessa del provider), quelle che il progetto ha già si possono ancora leggere (quindi `terraform plan` e `import` funzionano), eliminare (quindi toglierle dalla configurazione, o `terraform destroy`, si applica), e disattivare dove hanno un attributo `is_enabled`. Crearle, modificarle o riattivarle risponde ancora 402.

Altre risorse vendute dal tuo piano, come i modelli, i campi personalizzati e i gruppi di monitor, richiedono ancora il piano per essere lette, quindi un piano che le aggiorna risponde 402; si possono comunque eliminare, per esempio con `terraform destroy -refresh=false`.

Le autorizzazioni di una chiave API non si eliminano una per una sotto Growth, perché eliminare un'autorizzazione di blocco darebbe alla chiave più accesso: esegui `terraform state rm` sulle risorse delle autorizzazioni, poi distruggi la chiave, e le sue autorizzazioni se ne vanno con lei.

### Un progetto bloccato

`This project has been blocked. Please contact your administrator.` arriva con lo stato `403`: un amministratore principale ha bloccato il progetto, e finché non lo sblocca, nessuno tranne un amministratore principale agisce al suo interno, nemmeno le chiavi API del progetto.

## Record e ricerche

### ID di un altro progetto

Ogni ID che una risorsa nomina - le etichette di un monitor, la pagina di stato di un gruppo di pagina di stato, il sito di un dispositivo di rete, i team di una regola di escalation - deve essere un record del progetto a cui appartiene la tua chiave API. L'ID di un record di un altro progetto, un ID che non esiste e l'ID di un record che la chiave non può leggere ricevono tutti la stessa risposta, che nomina il campo e l'ID:

```text
This network device references records that are not in this project: Network Site "…". Please pick values from this project and try again.
```

Di solito significa che un ID è stato copiato dalla configurazione o dallo stato di un altro progetto, oppure che il record è stato eliminato fuori da Terraform. Fai riferimento al record tramite la sua risorsa o una sorgente dati nella stessa configurazione (`oneuptime_label.critical.id`) invece di un ID letterale, e applica di nuovo. Una persona indicata come utente deve essere membro del progetto.

### Ricerche che non trovano nulla o ne trovano diversi

Una sorgente dati trova esattamente un record, oppure ferma il piano. `Not Found` dice che nessun record ha l'`id`, o che nessuno corrisponde agli argomenti che hai impostato; `Ambiguous Match` dice che ne corrispondono diversi. Correggi gli argomenti, impostane altri per restringere la ricerca a uno solo, oppure cerca il record per `id`. [Leggere ciò che esiste già](/docs/terraform/complete-guide#leggere-ciò-che-esiste-già) ne dà le regole.

### Nomi che un altro record ha già

Team, etichette, policy di reperibilità e pianificazioni di reperibilità hanno ciascuno un nome tutto loro in un progetto, comunque siano scritte maiuscole, minuscole e spazi, e così molti altri tipi, come le gravità degli incidenti, gli stati dei monitor e le pagine di stato. Una creazione, o una ridenominazione, verso un nome che ha già un altro record del suo tipo riceve come risposta `400`, per esempio `There is already an on-call policy called Primary in this project. Pick another name.` o `Incident Severity with the same name already exists.` I record che condividevano già un nome lo mantengono, e gli elenchi di team, etichette, policy di reperibilità e pianificazioni di reperibilità nella dashboard li contrassegnano.

Un progetto che richiede nomi univoci, come fa un nuovo progetto, in **Impostazioni del progetto → Base → Progetto → Nomi univoci**, applica la stessa regola a monitor, modelli, chiavi API e alla maggior parte degli altri tipi a cui dai un nome: `Another monitor in this project is already called API Health Check, and the project requires unique names. Pick another name.` I record che condividevano un nome prima che il progetto lo richiedesse lo mantengono finché non vengono rinominati: quella scheda li elenca, e i loro elenchi li contrassegnano.

Terraform esegue in parallelo le modifiche di un apply, quindi una creazione o una ridenominazione verso un nome che un'altra risorsa lascia nello stesso apply, con una ridenominazione o un'eliminazione, può essere rifiutata finché quella lo ha ancora. Il provider allora riprova fino a 30 secondi, quindi una catena di ridenominazioni, come A in B mentre B diventa C, va a buon fine in un solo apply, e così anche una risorsa che prende il nome di una risorsa che l'apply elimina. Uno scambio, A in B e B in A, o qualunque catena di ridenominazioni che finisce dove è iniziata, non va mai a buon fine, e nemmeno un nome che ha un record fuori dalla configurazione, come una gravità che OneUptime ha creato con il progetto: dopo 30 secondi l'apply fallisce con `The name was still taken after asking again for 30 seconds.` Dai alla risorsa un nome che nessuno ha, o importa con `terraform import` il record che ha il nome. Quando la tua chiave API può leggere quel record, l'errore lo nomina e indica la riga da eseguire, come `terraform import oneuptime_monitor.<name> <id>`: nella risorsa che l'apply stava creando, o in una risorsa a sé quando l'apply ne stava rinominando una. Per uno scambio, rinomina una delle risorse con un nome che nessuno ha, applica, poi fai il resto della modifica.

Un record archiviato mantiene il suo nome, e nulla di ciò che un apply fa ai record in servizio lo libera. Una creazione o una ridenominazione verso quel nome fallisce subito, e il messaggio dice dove annullarne l'archiviazione: annulla l'archiviazione o scegli un altro nome.

Con un provider meno recente o un OneUptime meno recente, il primo rifiuto fa fallire l'apply: applica di nuovo, oppure aggiungi un `depends_on` dalla risorsa che prende il nome a quella che lo lascia.

### Domini e identificatori che un altro record ha già

Il dominio di una pagina di stato, di una dashboard o di un modulo, un dominio del progetto e l'identificatore di un host o di un cluster Kubernetes appartengono anch'essi a un solo record ciascuno, comunque siano scritte maiuscole e minuscole. Una creazione, o una modifica, verso uno di essi che ha già un altro record riceve come risposta `400`, come `Status Page Domain with the same fullDomain already exists.`

Anche qui il provider riprova fino a 30 secondi, quindi spostare un dominio da una risorsa a un'altra in un solo apply, che elimina l'una e crea l'altra in parallelo, va a buon fine in un solo apply. Uno scambio di due valori non va mai a buon fine, e nemmeno un valore che ha un record fuori dalla configurazione: dopo 30 secondi l'apply fallisce con `The value was still taken after asking again for 30 seconds.` Dai alla risorsa un valore che nessuno ha, o importa con `terraform import` il record che ha il valore. Per uno scambio, dai a una delle risorse un valore temporaneo, applica, poi fai il resto della modifica.

Un valore che ha solo un record archiviato, come il nome host di un host archiviato, fallisce subito, e il messaggio dice che cosa fare: annulla l'archiviazione di quel record o scegli un altro valore.

## Piani che non si stabilizzano

### Risultato incoerente dopo l'apply

`Provider produced inconsistent result after apply` significa che il provider ha restituito valori diversi da quelli che aveva pianificato. I provider più vecchi lo facevano con valori che il server calcola: i valori predefiniti che il server aggiunge dentro `monitor_steps`, orari che il server scriveva in un altro modo, valori incapsulati come `probe_version`, e attributi che il server tiene aggiornati, come quando un monitor delle richieste in arrivo ha ricevuto il suo ultimo heartbeat. Leggevano anche un numero decimale come null quando l'API lo inviava come testo, quindi ogni apply di una regola di colore delle barre di una pagina di stato falliva su `uptime_percent_greater_than_or_equal_to`. I provider attuali gestiscono tutto questo: gli orari vengono confrontati come istanti, gli elenchi di etichette sono insiemi, i numeri vengono riletti come li hai scritti, e un attributo che non hai impostato mantiene il suo valore pianificato finché il prossimo aggiornamento non legge quello del server.

OneUptime conserva anche alcuni valori in una grafia propria, come un link con una `/` dopo l'host. I provider più vecchi prendevano anche questo per un altro valore. Un provider attuale mantiene un valore del genere nello stato come lo scrive la tua configurazione, e pianifica una modifica solo quando OneUptime ne ha un altro.

:::steps
1. Aggiorna il provider: mantieni `version = "{{TERRAFORM_PROVIDER_VERSION}}"` nel requisito del provider, ed esegui `terraform init -upgrade`.
2. Applica di nuovo. Una risorsa che l'apply fallito ha lasciato contrassegnata come tainted viene sostituita una volta, e dopo i piani sono vuoti. Per conservare invece la risorsa così com'è, togli prima il contrassegno tramite il suo indirizzo: `terraform untaint oneuptime_status_page_history_chart_bar_color.operational`.
:::

Se non puoi ancora aggiornare, scrivi il valore come lo conserva OneUptime. L'errore lo mostra dopo `but now`:

| Risorsa | Attributo | Invece di | Scrivi |
| --- | --- | --- | --- |
| `oneuptime_openstack_cloud` | `auth_url` | `"https://keystone.example.com:5000/v3"` | `"https://keystone.example.com:5000"` |
| `oneuptime_vcenter` | `vcenter_url` | `"https://vcsa.example.com/ui"` | `"https://vcsa.example.com"` |
| `oneuptime_status_page_domain`, `oneuptime_dashboard_domain`, `oneuptime_form_domain` | `subdomain` | `"@"` | `""` |
| `oneuptime_status_page_header_link`, `oneuptime_status_page_footer_link` | `link` | `"https://www.example.com"` | `"https://www.example.com/"` |
| `oneuptime_service` | `runbook_url`, `repository_url` | `"https://www.example.com"` | `"https://www.example.com/"` |
| `oneuptime_status_page_subscriber` | `subscriber_email` | `"Jane@Example.com"` | `"jane@example.com"` |
| `oneuptime_status_page_subscriber` | `subscriber_phone` | `"0044 20 7946 0958"` | `"+442079460958"` |
| `oneuptime_service_ai_note` | `note` | `<<-EOT ... EOT` | `chomp(<<-EOT ... EOT)` |

Ogni altro link e indirizzo email viene conservato allo stesso modo.

Se un provider attuale fallisce ancora in questo modo, segnalalo su [github.com/OneUptime/oneuptime/issues](https://github.com/OneUptime/oneuptime/issues), con la versione del provider, il tipo di risorsa, il più piccolo blocco `resource` che fallisce, e l'errore completo. L'errore nomina l'attributo il cui valore è cambiato, che è la cosa più utile da inviare.

### Una risorsa lascia lo stato, e l'apply successivo la crea di nuovo

Una lettura per ID risponde `404` sia per un record che non esiste sia per uno che la chiave API non può leggere: l'API non dice nulla di un record che non ti mostra. Terraform interpreta un `404` durante l'aggiornamento come una risorsa eliminata fuori da Terraform. La toglie dallo stato, e il `terraform apply` successivo la crea di nuovo, accanto a quella che c'è ancora.

Succede quando la chiave che gestisce una risorsa non può più leggerla: la sua autorizzazione di lettura è stata limitata a etichette che la risorsa non porta, o alle risorse di cui i suoi team sono proprietari, o un blocco le sottrae la risorsa - oppure sono cambiati le etichette o i proprietari della risorsa.

**Prima di pianificare:**

- Dai alla chiave, per ogni tipo di risorsa che gestisce, un'autorizzazione di lettura che raggiunga ogni risorsa che gestisce: con ambito **Tutti**, o limitata alle etichette che quelle risorse portano. Le autorizzazioni di modifica ed eliminazione di una chiave raggiungono solo ciò che può leggere.
- Leggi il piano prima di applicarlo: una risorsa pianificata per la creazione che non hai aggiunto è una risorsa che la chiave non può più leggere.

**Quando lo stato ha già perso una risorsa:** restituisci alla chiave il suo accesso in lettura, poi [importa](/docs/terraform/importing-resources) la risorsa invece di applicare, così Terraform adotta quella che esiste invece di crearne una seconda. Se una copia è già stata creata, elimina quella che non vuoi.

### Una priorità o un ordine che si sposta

Ogni elenco che metti in ordine nella dashboard mantiene il numero che riceve ciascuna risorsa: gli stati dei monitor (`priority`), gli stati e le gravità di incidenti e avvisi, i campi personalizzati, le pipeline dei log e i filtri di scarto (`sort_order`), i gruppi e le risorse delle pagine di stato, le regole di escalation, i livelli delle pianificazioni e il resto. Impostare un numero colloca quella risorsa e non ne sposta nessun'altra, così una configurazione che numera un intero elenco, come `order = index(local.severities, each.key) + 1` su un `for_each` di `local.severities`, viene applicata esattamente come è scritta, in qualunque ordine arrivino le scritture del provider, e il piano successivo è vuoto.

- Dai a ciascuna risorsa il proprio numero: due con lo stesso numero lo mantengono entrambe, una accanto all'altra, in un ordine che non scegli tu.
- Una risorsa creata senza numero va in fondo al suo elenco. Un nuovo stato di incidente o di avviso va invece appena sopra lo stato risolto, e un nuovo stato del monitor appena sopra lo stato offline.
- Eliminare una risorsa lascia un vuoto nei numeri, il che non cambia nulla: un elenco segue i suoi numeri, non il conteggio.
- Trascinare una risorsa nella dashboard di OneUptime rinumera tutto il suo elenco dall'alto, e il piano successivo lo mostra come modifiche. Metti in ordine in Terraform le risorse che Terraform gestisce.
- Gli stati predefiniti mantengono il loro ordine: una modifica che metterebbe due di essi allo stesso numero, o fuori ordine, viene rifiutata, spiegando il perché. Quando un apply sposta stati predefiniti oltre i vecchi numeri degli altri, una delle sue scritture può arrivare per prima e incontrare quel rifiuto; esegui di nuovo l'apply e si completa.

### Attributi di sola lettura

`Invalid Configuration for Read-Only Attribute` ferma il piano quando una configurazione imposta un attributo che solo OneUptime scrive. Chi ha creato un record, e chi lo ha archiviato, risolto o preso in carico, viene registrato dalla richiesta: la persona che ha effettuato l'accesso, e nessuno per una richiesta fatta con una chiave API, che è il modo in cui Terraform accede. Quindi `created_by_user_id`, e ogni altro attributo che termina con `_by_user_id`, si può leggere da una risorsa o da una sorgente dati, ma non impostare. Lo stesso vale per `archived_at`: impostare `is_archived` registra quando la risorsa è stata archiviata, e applicarlo di nuovo senza modifiche mantiene quell'orario. Togli l'attributo dal blocco della risorsa; nient'altro cambia nella risorsa.

### Un tipo di risorsa rinominato

`has been renamed to` avverte che un tipo di risorsa ha un nuovo nome. I tipi di risorsa ora mantengono interi parole come IoT e vCenter: `oneuptime_iot_fleet` e `oneuptime_vcenter`, dove i provider più vecchi le dividevano (`oneuptime_io_t_fleet`, `oneuptime_v_center`). I vecchi nomi continuano a funzionare come alias deprecati. Per passare al nuovo nome senza sostituire nulla, rinomina la risorsa nella tua configurazione e di' a Terraform che è stata spostata:

```hcl
resource "oneuptime_iot_fleet" "factory" {
  name = "Factory floor"
}

moved {
  from = oneuptime_io_t_fleet.factory
  to   = oneuptime_iot_fleet.factory
}
```

`terraform plan` mostra allora lo spostamento e nessun'altra modifica. Lo spostamento tra tipi di risorsa richiede Terraform 1.8 o successivo, oppure OpenTofu 1.12 o successivo; con una versione più vecchia, mantieni il vecchio nome, che continua a funzionare. Le sorgenti dati sono state rinominate allo stesso modo: cambia il nome, e nient'altro.

### Monitor creati prima degli ID dei passaggi

Gli ID dentro i passaggi di un monitor - di ogni passaggio, criterio, e modello di incidente e di avviso - li assegna il server. Le versioni più vecchie di OneUptime assegnavano ID solo ai criteri, e una nuova serie a ogni scrittura, quindi un monitor scritto tramite l'API, come lo era ogni monitor creato dal provider, veniva salvato con un passaggio senza ID. Le sue sonde lo controllavano ancora e il suo stato cambiava ancora, ma la pagina del monitor non trovava i suoi controlli, i suoi incidenti non potevano risolversi da soli, e ogni `terraform apply` che modificava `monitor_steps` staccava gli incidenti aperti dai loro criteri.

L'attuale OneUptime assegna a ciascuno di essi un ID alla creazione, li mantiene a ogni apply, e completa quelli mancanti dei monitor esistenti quando viene aggiornato. Nulla cambia nella tua configurazione: non ci sono ancora ID da scrivere. Un incidente che il vecchio comportamento ha lasciato aperto si chiude al prossimo ripristino del monitor, purché il criterio che lo ha aperto ci sia ancora; uno il cui criterio è stato sostituito da un apply precedente va risolto una volta a mano.

## Configurazione che il provider rifiuta

### Valori vuoti

Il provider rifiuta un elenco, una mappa o un testo vuoti in `monitor_steps` e nelle sue parti, come `monitor_steps = []`, `request_headers = {}` o `request_body = ""`:

```text
Attribute monitor_steps list must contain at least 1 elements, got: 0
```

Ometti invece l'attributo: un attributo che non c'è non è impostato. [Passaggi del monitor](/docs/terraform/monitor-steps) elenca cosa accetta ogni parte.

### Un nome dove va un ID

Un attributo che contiene l'ID di un altro record, come `team_id` o le `labels` di un monitor, prende l'ID di quel record: un UUID. Un nome o uno slug lì ferma il plan:

```text
"sre" is not the ID of a oneuptime_team: OneUptime IDs are UUIDs, such as 550e8400-e29b-41d4-a716-446655440000. Refer to the resource instead (oneuptime_team.<name>.id), or read the ID with the oneuptime_team data source.
```

Fai riferimento alla risorsa del record, come in `team_id = oneuptime_team.sre.id`, oppure leggi il record con una [sorgente dati](/docs/terraform/complete-guide#leggere-ciò-che-esiste-già). Se l'attributo indica una persona, scrivi il suo indirizzo email nell'attributo accanto, come `user_email`.

### Il JSON della dashboard

Il JSON che la dashboard e l'API mostrano per una risorsa è ciò che l'API invia, non una configurazione Terraform: in Terraform i nomi degli attributi sono in snake_case, i valori si scrivono in un altro modo, e molti campi appartengono al server. Incollato in un file `.tf`, non funziona.

- Per adottare la risorsa, [importala](/docs/terraform/importing-resources): la pagina **Terraform** della dashboard scrive la configurazione per te.
- Per scriverne una nuova, parti dagli [Esempi](/docs/terraform/examples).
- Per i passaggi di un monitor, scrivi l'attributo tipizzato `monitor_steps` che [Passaggi del monitor](/docs/terraform/monitor-steps) descrive: togli gli involucri `{_type, value}`, scrivi le chiavi camelCase in snake_case, e ometti ogni `id`.

## Versioni e registro

### Una versione mai pubblicata

`no available releases match the given constraints` significa che nessuna versione pubblicata soddisfa il vincolo di versione. Non tutte le release di OneUptime pubblicano un provider: una release il cui provider non è cambiato non ne pubblica nessuno, quindi un vincolo che nomina una sola versione esatta può nominare una versione che non esiste. Usa invece un intervallo:

```hcl
terraform {
  required_providers {
    oneuptime = {
      source  = "oneuptime/oneuptime"
      version = "{{TERRAFORM_PROVIDER_VERSION}}"
    }
  }
}
```

Su un'istanza OneUptime self-hosted, limita l'intervallo alla versione della tua istanza OneUptime, come mostra [Configurazione self-hosted](/docs/terraform/self-hosted#scegliere-la-versione-del-provider). [Utilizzo del registro](/docs/terraform/registry#come-sono-numerate-le-versioni) spiega come sono numerate le versioni.

### Una versione i cui checksum non corrispondono

`checksum list has unexpected SHA-256 hash` significa che i file che la release serve per quella versione non sono quelli che il registro ha letto quando la versione è stata pubblicata. Il registro conserva i checksum che ha letto allora, e `init` controlla ogni download rispetto a essi. I file di 14.3.0, 16.0.0, 17.0.0, 17.1.0 e 17.2.0, e di alcune versioni più vecchie dalla 11.x alla 14.0.x, sono stati compilati e caricati una seconda volta dopo che i registri li avevano letti, quindi `init` rifiuta quelle versioni su ogni piattaforma, con Terraform come con OpenTofu. Un file di lock non lo aggira: `init` confronta il checksum del registro con quello della release prima di leggere il file di lock.

Usa un'altra versione: 17.3.0 o più recente, oppure 15.0.0. Un intervallo che consente una versione più recente la prende con `terraform init -upgrade`. Quando una versione del genere viene pubblicata di nuovo, lo è come la versione di patch successiva, per esempio 17.2.1 per 17.2.0, con lo stesso provider dentro, e un intervallo che consente quella patch la prende.

Per controllare una versione prima di usarla, vedi [Verificare i checksum di una versione](/docs/terraform/registry#verificare-i-checksum-di-una-versione).

## Connettersi a un'istanza OneUptime self-hosted

### Certificati

`x509: certificate signed by unknown authority` significa che la macchina che esegue Terraform non si fida del certificato che la tua istanza OneUptime presenta, di solito uno di un'autorità di certificazione privata. Il provider lo verifica con l'archivio attendibile di quella macchina. Aggiungi lì la tua autorità di certificazione, su ogni macchina e runner di CI che esegue Terraform: vedi [TLS e certificati](/docs/terraform/self-hosted#tls-e-certificati). Non esiste un'impostazione per saltare la verifica.

### Una pagina web al posto dell'API

`invalid character '<' looking for beginning of value` significa che ha risposto una pagina web dove il provider si aspettava l'API: `oneuptime_url` ha un percorso dopo l'host, come `/dashboard`, oppure ha risposto un proxy davanti a OneUptime. Imposta `oneuptime_url` con il solo indirizzo della tua istanza OneUptime, come `https://oneuptime.example.com`: il provider aggiunge `/api` da solo.

### Connessioni che falliscono

`failed to execute request` con `connection refused`, `no such host` o `Client.Timeout exceeded` significa che non è tornata nessuna risposta. Controlla che l'indirizzo e la porta siano giusti e raggiungibili da dove gira Terraform, e imposta `HTTPS_PROXY` se la macchina raggiunge internet tramite un proxy. Il provider attende fino a 60 secondi ogni risposta. Riprova una lettura o un'eliminazione fino a tre volte quando non arriva nessuna risposta, o la risposta è `429`, `502`, `503` o `504`, ma mai una creazione o una modifica: dopo che una creazione fallisce così, guarda nella dashboard prima di applicare di nuovo, nel caso sia stata fatta.

## Ottenere più dettagli

Il provider scrive i suoi avvisi nel log di Terraform. Esegui il comando con `TF_LOG_PROVIDER=WARN` per vederli, e con `TF_LOG_PATH` per conservarli in un file:

```bash
TF_LOG_PROVIDER=WARN TF_LOG_PATH=terraform.log terraform plan
```

`OneUptime rejected a column in the select; dropping it and retrying` nomina una colonna che OneUptime non ha voluto inviare alla chiave del provider, di solito per mancanza di un'autorizzazione. Quell'attributo resta vuoto nello stato, quindi può apparire come una modifica a ogni piano.

## Sei ancora bloccato?

Apri una issue su [github.com/OneUptime/oneuptime/issues](https://github.com/OneUptime/oneuptime/issues) con la versione del provider (`terraform version` la stampa dopo `init`), il blocco della risorsa e l'errore completo. Il provider è generato dal codice di OneUptime, quindi le sue issue sono tenute nel repository principale.

## Prossimi passi

:::cards
- [Importare risorse](/docs/terraform/importing-resources): Adottare ciò che hai creato nella dashboard, e correggere gli errori di importazione.
- [Configurazione self-hosted](/docs/terraform/self-hosted): L'indirizzo, la versione e i certificati della tua istanza OneUptime.
- [Guida completa](/docs/terraform/complete-guide): Autenticazione, sorgenti dati, stato e aggiornamenti.
- [Passaggi del monitor](/docs/terraform/monitor-steps): Ogni attributo dei controlli di un monitor.
:::

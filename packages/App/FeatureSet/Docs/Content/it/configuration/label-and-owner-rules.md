# Regole per etichette e proprietari

Le regole per le etichette e le regole per i proprietari organizzano le risorse al posto tuo. Una **regola per etichette** aggiunge etichette a ogni nuova risorsa che le corrisponde, e una **regola per proprietari** le aggiunge utenti e team come proprietari: così un nuovo incidente del database riceve l'etichetta _Database_ e appartiene al team del database senza che nessuno debba ricordarsene.

:::cards
- [Creare una regola](#creare-una-regola): Due passaggi: a cosa corrisponde la regola, poi cosa aggiunge.
- [Ereditare etichette e proprietari](#ereditare-etichette-e-proprietari): Trasmettere ciò che portano i monitor, gli host e i servizi di un evento.
- [Quando vengono eseguite le regole](#quando-vengono-eseguite-le-regole): Le nuove risorse, e **Esegui ora** per quelle che hai già.
:::

## Come funziona

Le regole vengono eseguite quando si crea una risorsa. Ogni regola abilitata controlla le sue condizioni sulla nuova risorsa, e ogni regola che corrisponde aggiunge ciò che aggiunge.

```mermaid title="Cosa succede quando si crea una risorsa"
flowchart TB
    C["Si crea una risorsa"] --> R["Ogni regola abilitata<br/>per quel tipo di risorsa"]
    R --> M{"Le condizioni<br/>corrispondono?"}
    M -->|"No"| X["Non si aggiunge nulla"]
    M -->|"Sì"| A["Etichette o proprietari<br/>aggiunti"]
    A --> N["Proprietari avvisati se<br/>Notifica ai proprietari è attivo"]
```

Le etichette e i proprietari servono a filtrare e raggruppare le risorse, decidono chi OneUptime avvisa al loro riguardo e cosa raggiungono le [autorizzazioni limitate per etichette o alle proprie risorse](/docs/permissions/index). Le regole le mantengono coerenti senza che nessuno debba ricordarsene.

## Dove trovare le regole

Ogni prodotto con etichette e proprietari ha entrambe le regole nelle sue **Impostazioni** (per monitor, pagine di stato, incidenti, avvisi, manutenzione programmata e Sicurezza dei dati, in **Regole**): monitor, incidenti ed episodi di incidente, avvisi ed episodi di avviso, eventi di manutenzione, pagine di stato, servizi, host, cluster Kubernetes, host Docker, cluster Docker Swarm, host Podman, cluster Proxmox, cloud OpenStack, vCenter VMware, cluster Ceph, storage array, database, archivi dati, tabelle, code, flotte IoT, funzioni serverless, risorse cloud, applicazioni RUM, dashboard, policy di reperibilità, turni di reperibilità, policy per le chiamate in arrivo, flussi di lavoro, runbook, dispositivi di rete e SLO.

Per esempio, le regole per le etichette dei monitor sono in **Monitor → Regole → Regole etichette**, e quelle degli SLO in **SLOs → Impostazioni → Regole etichette**. **Impostazioni** e **Regole** sono inizialmente chiuse nel menu laterale: fai clic sul titolo della sezione per aprirla. Le pagine degli incidenti e degli avvisi hanno una scheda **Regole degli incidenti** (o **Regole degli avvisi**) e una scheda **Regole degli episodi**.

## Creare una regola

Tutte le regole per etichette e per proprietari si creano allo stesso modo, in due passaggi.

:::steps
### Aprire l'elenco delle regole

Apri la pagina **Regole etichette** o **Regole del proprietario** del prodotto e fai clic sul suo pulsante di creazione, che porta il nome della regola, per esempio **Crea: Monitor Label Rule**.

### Scegliere a cosa corrisponde la regola

Nel passaggio **Corrispondenza**, **Si applica a** parte da ogni nuova risorsa, per esempio **Tutti gli host** in una regola per gli host. Per restringerla, scegli **Solo gli host che soddisfano le condizioni** e compila la condizione che si apre; fai clic su **Aggiungi condizione** per ogni altra condizione che la risorsa deve soddisfare. Con due o più condizioni, scegli **Soddisfa tutte** o **Soddisfa almeno una**. Una regola etichette per incidenti o avvisi può corrispondere anche per **Tipo di monitor**, così tutto ciò che segnalano i tuoi monitor dei certificati riceve la stessa etichetta.

### Scegliere cosa aggiunge la regola

Nel passaggio **Etichette**, scegli le **Etichette da aggiungere**. In una regola per proprietari il passaggio è **Proprietari**: **Aggiungi proprietario** apre un unico elenco di persone e team.

Il **Nome** viene compilato in base alle tue scelte (_Aggiungi Production_, _Aggiungi Platform come proprietari_) e le segue finché non scrivi un nome tuo. Una regola che si limita a ereditare prende invece il nome di ciò da cui eredita (vedi sotto).

### Controllare i campi chiusi

**Altri campi** contiene la **Descrizione** facoltativa e, in una regola per proprietari, **Notifica ai proprietari**, attiva per impostazione predefinita: i proprietari che una regola aggiunge ricevono la stessa notifica «sei stato aggiunto come proprietario» di un proprietario aggiunto a mano. Disattivala per aggiungere proprietari senza avvisarli.

### Salvare la regola

Nell'ultimo passaggio, fai di nuovo clic sul pulsante con il nome della regola, per esempio **Crea: Monitor Label Rule**. La regola parte abilitata e l'elenco la mostra con un'etichetta verde **Abilitato**.
:::

Una nuova regola deve aggiungere qualcosa: almeno un'etichetta (o un proprietario) oppure, in una regola di incidenti, avvisi o manutenzione programmata, qualcosa che eredita (vedi sotto). Per mettere in pausa una regola senza eliminarla, disattiva **Abilitato** nel suo modulo di modifica; l'elenco mostra allora un'etichetta grigia **Disabilitato**. In una regola per proprietari di incidenti o avvisi basta anche un team in **Team del creatore**.

### Comunque venga creata la regola

Lo stesso vale per una regola creata tramite l'API, Terraform, un flusso di lavoro o un'[importazione di regole per etichette](/docs/configuration/label-rule-import-export): OneUptime rifiuta una nuova regola che non aggiunge nulla, con un messaggio che indica i campi da compilare. Questi messaggi sono in inglese in tutte le lingue.

| Regola | Messaggio |
| --- | --- |
| Regola per etichette | This label rule adds nothing. Choose at least one label in Labels to Add. |
| Regola per etichette di incidenti, avvisi o manutenzione programmata | This label rule adds nothing. Choose at least one label in Labels to Add, or turn on an Inherit Labels switch. |
| Regola per proprietari | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams. |
| Regola per proprietari di incidenti o avvisi | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, a team in Creator's Teams, or turn on an Inherit Owners switch. |
| Regola per proprietari di manutenzione programmata | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, or turn on an Inherit Owners switch. |

- **API**: imposta `labelsToAdd` (oppure `ownerUsers` / `ownerTeams`) su almeno un record del progetto, oppure uno degli interruttori `inheritLabelsFrom…` (`inheritOwnersFrom…`) della regola su `true`, un booleano JSON. In una regola per proprietari di incidenti o avvisi basta anche un team in `creatorTeams`.
- **Terraform**: una risorsa di regola per etichette o per proprietari che non aggiunge nulla fallisce in `terraform apply` con il messaggio qui sopra. Assegnale `labels_to_add` (oppure `owner_users` / `owner_teams`) o attiva uno dei suoi interruttori di ereditarietà.

Le regole che hai già non vengono toccate: vedi [Modificare una regola](#modificare-una-regola).

## Ereditare etichette e proprietari

Le regole di incidenti, avvisi e manutenzione programmata possono anche trasmettere ciò che portano le risorse coinvolte da un evento. Sotto **Etichette da aggiungere** (o **Proprietari**), la sezione chiusa **Eredita etichette** (o **Eredita proprietari**) contiene sei interruttori:

- **Eredita etichette dai monitor**: ogni etichetta dei monitor dell'incidente viene aggiunta anche all'incidente. Un avviso ha un solo monitor, quindi in una regola di avvisi l'interruttore è **Eredita etichette dal monitor** (e in una regola per proprietari degli avvisi, **Eredita proprietari dal monitor**).
- **Eredita etichette dagli host**, **Eredita etichette dai cluster Kubernetes**, **Eredita etichette dagli host Docker**, **Inherit Labels From Podman Hosts** ed **Eredita etichette dai servizi** fanno lo stesso per quelle risorse.

Le regole per proprietari hanno gli stessi sei interruttori per i proprietari (**Eredita proprietari dai monitor** e così via). Finché nessun interruttore è attivo, la sezione chiusa dice a cosa serve; in una regola che eredita si apre da sola. Le regole degli episodi non hanno interruttori di ereditarietà.

Una regola che eredita può lasciare vuoto **Etichette da aggiungere** (o **Proprietari**): aggiunge ciò che eredita. Una regola del genere prende il nome di ciò da cui eredita:

| Interruttori attivi | Nome |
| --- | --- |
| **Eredita etichette dai monitor** | _Eredita etichette da: monitor_ |
| **Eredita etichette dai monitor** ed **Eredita etichette dagli host** | _Eredita etichette da: monitor, host_ |
| **Eredita etichette dal monitor**, in una regola di avvisi | _Eredita etichette da: monitor_ |

Il nome segue gli interruttori finché non scegli un'etichetta (la regola prende allora il nome delle sue etichette) o scrivi un nome tuo.

### Il team del creatore

Una regola per proprietari di incidenti o avvisi ha una voce in più, l'ultima della sua sezione **Eredita proprietari**: **Team del creatore**, un elenco di team. Quando la persona che dichiara un incidente corrispondente, o crea un avviso corrispondente, è membro di un team dell'elenco, anche quel team diventa proprietario. È un elenco e non tutti i suoi team perché le persone entrano per impostazione predefinita nel team **Membri** del progetto, e rendere tutti proprietari non aiuta nessuno. Un incidente o un avviso creato da un monitor, un flusso di lavoro, un modulo o una chiave API non ha un creatore, quindi non riceve nessuno di questi team. Vengono avvisati come dice **Notifica ai proprietari** della regola, e una regola che aggiunge solo loro si chiama _Aggiungi il team del creatore come proprietario_. Tramite l'API, l'elenco è `creatorTeams`.

La persona che dichiara un incidente o crea un avviso ne diventa proprietaria qualunque cosa dicano le regole, e i moduli di creazione elencano nel loro riepilogo ogni regola del proprietario che verrà eseguita, e chi aggiungerà: vedete [Chi ne sarà proprietario](/docs/incidents/declaring-incidents#chi-ne-sarà-proprietario).

## Modificare una regola

Il modulo di modifica di una regola ha gli stessi due passaggi e aggiunge l'interruttore **Abilitato**. Non pretende ciò che la regola aggiunge: una regola salvata prima che OneUptime lo chiedesse (tramite l'API, Terraform, un'importazione o il vecchio modulo) può non aggiungere nulla, e una modifica può togliere tutto ciò che una regola aggiunge.

Una regola del genere si può comunque rinominare, disattivare o eliminare, anche tramite l'API e Terraform. L'elenco contrassegna una regola che non aggiunge nulla con **Non aggiunge nulla** accanto al suo stato, e lo stesso fa la pagina della regola. Modificala per scegliere cosa aggiunge, oppure eliminala.

Una regola le cui etichette di corrispondenza sono tutte eliminate viene disattivata invece di corrispondere a ogni risorsa, e l'elenco la segnala con **Limitata a record eliminati** accanto al suo stato. Modificatela per scegliere a cosa corrisponde, poi riattivatela. Vedete [Quando vengono eliminati i record a cui una regola è limitata](/docs/incidents/settings#quando-vengono-eliminati-i-record-a-cui-una-regola-è-limitata).

## Quando vengono eseguite le regole

Ogni regola abilitata viene eseguita quando si crea una risorsa, dalla dashboard o tramite l'API, e ogni regola che corrisponde aggiunge ciò che aggiunge:

- Se corrispondono più regole, aggiungono tutte le loro etichette e i loro proprietari.
- Una regola non toglie mai nulla: né le etichette o i proprietari aggiunti a mano, né quelli che ha aggiunto lei stessa.
- Una regola disabilitata non fa nulla.

Una regola scritta oggi si applica alle risorse create dopo. Per applicarla a quelle che hai già, usa **Esegui ora**: vedi [Eseguire le regole sulle risorse esistenti](/docs/configuration/run-rules-now). Le regole per etichette si possono anche copiare tra progetti: vedi [Importare ed esportare regole per etichette](/docs/configuration/label-rule-import-export).

## Pattern

Un pattern nelle condizioni di una regola è un'espressione regolare nella sintassi di JavaScript, come `^checkout-.*`, e non distingue maiuscole e minuscole. OneUptime lo esegue in un tempo che cresce solo con il testo che legge, comunque il pattern sia scritto. I lookahead e i lookbehind funzionano, come `^prod-(?!test)` e `(?<=db-)\d+`.

Due tipi di pattern non possono essere eseguiti così. Una regola che ne contiene uno viene rifiutata al salvataggio, dalla dashboard, dall'API, da Terraform o da un'importazione, con un messaggio che dice cosa cambiare:

- Un riferimento all'indietro, come `\1` o `\k<name>`, che corrisponde di nuovo a ciò che un gruppo precedente ha trovato.
- Un pattern troppo grande per essere eseguito, come uno che ripete una parte migliaia di volte.

Una regola salvata prima con uno di questi non corrisponde a nulla finché non cambiate il suo pattern. Vale per ogni tipo di regola che ha pattern, non solo per le regole di etichette e di proprietari.

Le regole di uno stesso tipo di un progetto condividono anche una quota di lavoro per ogni risorsa che controllano. È molto più di quanto servano a regole reali: ci stanno diecimila pattern semplici, e ogni testo che le regole leggono, come una descrizione lunga, la fa crescere in proporzione alla sua lunghezza. Una regola i cui pattern richiedono più di quanto resta non corrisponde a quella risorsa, nemmeno quando la sua condizione è che un testo non corrisponda. Una regola di privacy che non si può controllare del tutto conta invece come corrispondente: l'incidente, l'avviso o l'episodio diventa privato, e il suo feed nomina le regole che non è stato possibile controllare.

## Regole scritte tramite l'API o Terraform

La dashboard salva ciò a cui si applica una regola come condizioni, nel campo `criteria` della regola. Anche l'API, Terraform, la CLI e i flussi di lavoro possono scriverle, oppure scrivere un'impostazione per ogni cosa che la regola controlla, come `hostNamePattern` o `hostLabels` in una regola per gli host. Queste due forme dicono la stessa cosa:

```json
{ "hostNamePattern": "^db-" }
```

```json
{
  "criteria": {
    "schemaVersion": 1,
    "filterCondition": "All",
    "filters": [
      {
        "field": "hostNamePattern",
        "operator": "MatchesPattern",
        "value": "^db-"
      }
    ]
  }
}
```

Una regola che ha `criteria` segue solo quelle condizioni, e conta ciò che è stato scritto per ultimo. Vale per ogni tipo di regola, non solo per le regole di etichette e di proprietari:

- **Un'impostazione scritta in una regola con condizioni** sostituisce ciò che queste ne dicevano. `criteria` diventa `null`, e le altre impostazioni della regola contengono ciò che dicevano le condizioni.
- **Le impostazioni non possono dire tutto**: né **Soddisfa almeno una** né **Non contiene**, per esempio. Una modifica che perderebbe una condizione del genere viene rifiutata, con un messaggio che dice cosa inviare al suo posto.
- **`criteria` e impostazioni inviate insieme** devono dire la stessa cosa, altrimenti la richiesta viene rifiutata.
- **Per tornare alle impostazioni**, inviale insieme a `criteria` come `null`.

Salvare una regola nella dashboard cambia ciò a cui si applica solo se ne modifichi le condizioni. Se qualcuno lo fa e la regola è gestita da Terraform, il piano successivo mostra la differenza e il `terraform apply` successivo riporta la regola a ciò che dice il file. Se viene rifiutato, perché le nuove condizioni dicono ciò che le impostazioni non possono dire, metti `criteria` nel file o sostituisci la regola con una nuova: `terraform apply -replace`.

## Passaggi successivi

:::cards
- [Eseguire le regole sulle risorse esistenti](/docs/configuration/run-rules-now): Applicare una regola alle risorse che hai già.
- [Importare ed esportare regole per etichette](/docs/configuration/label-rule-import-export): Copiare regole per etichette tra progetti in JSON.
- [Impostazioni e automazione degli incidenti](/docs/incidents/settings): Le altre regole che un incidente può eseguire.
- [Regole per etichette e proprietari degli SLO](/docs/slo/label-and-owner-rules): A cosa corrispondono le regole degli SLO.
:::

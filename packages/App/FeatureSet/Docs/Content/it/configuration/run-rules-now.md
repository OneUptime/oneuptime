# Eseguire le regole sulle risorse esistenti

Le regole per etichette, per proprietari e di privacy vengono eseguite automaticamente quando una risorsa viene **creata**. Una regola scritta oggi, quindi, non cambia nulla nei monitor, negli incidenti o negli host che hai già. **Esegui ora** colma questa lacuna: applica una regola a ogni risorsa che esiste già nel progetto.

```mermaid title="Cosa fa un'esecuzione"
flowchart TB
    S["Run Now"] --> E["Ogni risorsa del progetto"]
    E --> M{"Corrisponde alla regola?"}
    M -->|"No"| K["Lasciata com'è"]
    M -->|"Sì"| H{"Ha già ciò che<br/>la regola aggiunge?"}
    H -->|"Sì"| A["Contata come già applicata"]
    H -->|"No"| C["Etichette o<br/>proprietari aggiunti,<br/>oppure resa privata"]
```

## Quali regole si possono eseguire

- **Regole etichette** e **Regole del proprietario**, per ogni risorsa che le ha: monitor, incidenti, episodi di incidente, avvisi, episodi di avviso, eventi di manutenzione, pagine di stato, servizi, host, cluster Kubernetes, host Docker, cluster Docker Swarm, host Podman, cluster Proxmox, cloud OpenStack, vCenter VMware, pool XCP-ng, cluster Ceph, storage array, database, archivi dati, tabelle, pipeline, code, flotte IoT, funzioni serverless, risorse cloud, applicazioni RUM, dashboard, policy di reperibilità, pianificazioni di reperibilità, policy per le chiamate in arrivo, flussi di lavoro, runbook, dispositivi di rete e SLO.
- **Regole di privacy**, per incidenti, avvisi, episodi di incidente ed episodi di avviso.
- **Regole dei monitor** su una pagina di stato. Risincronizzano già la pagina ogni volta che si salva una regola; eseguirne una la risincronizza subito.
- **Regole dei gruppi di monitor** su una pagina di stato, se nel progetto i gruppi di monitor sono attivi. Come le regole dei monitor, risincronizzano la pagina ogni volta che si salva una regola; eseguirne una la risincronizza subito.
- **Regole dei monitor** su uno SLO. Risincronizzano già lo SLO ogni volta che si salva una regola; eseguirne una risincronizza subito i monitor dello SLO. Vedi [Monitor e regole dei monitor](/docs/slo/monitor-rules).

Le regole che compiono un'azione invece di descrivere una risorsa (**Regole di reperibilità**, **Regole di runbook**, **Regole IA** e **Regole di raggruppamento**) non si possono eseguire sui record esistenti. Eseguirle chiamerebbe persone, avvierebbe runbook, lancerebbe correzioni o riorganizzerebbe episodi per incidenti già conclusi.

## Prima di iniziare

Per eseguire una regola ti serve l'autorizzazione a modificare la regola **e** a leggere e modificare le risorse che cambia: per esempio, una regola per etichette dei monitor richiede sia l'autorizzazione a modificare le regole per etichette dei monitor sia quelle a leggere e a modificare i monitor. Le regole per proprietari richiedono anche l'autorizzazione ad aggiungere proprietari. Le regole dei monitor di una pagina di stato o di uno SLO richiedono solo l'autorizzazione a modificare la regola.

> [!IMPORTANT]
> Un'autorizzazione limitata a determinate etichette, o alle risorse di cui sei proprietario, non basta: un'esecuzione può cambiare tutte le risorse del progetto. Le block list dei team si applicano come ovunque, e anche un blocco limitato ad alcune etichette conta: un'esecuzione cambierebbe le risorse che portano quelle etichette, quindi un blocco con etichette sulla modifica delle risorse che una regola cambia rifiuta l'esecuzione.

Le regole di una rete chiedono lo stesso quando le esegui sui dispositivi che hai già. **Esegui ora** di una regola di assegnazione del sito o di etichette dei dispositivi richiede l'autorizzazione a modificare la regola, **Read Network Device** e **Edit Network Device**. **Simulazione** e **Esegui regola** di una regola di importazione automatica richiedono l'autorizzazione a modificare la regola, **Create Network Device** e, quando la regola ha un modello di monitor, **Create Monitor**. Ognuna deve coprire l'intero progetto. Vedi [Importare automaticamente con le regole di importazione automatica](/docs/monitor/network-device-monitor#importare-automaticamente-con-le-regole-di-importazione-automatica).

## Eseguire una regola

:::steps
### Aprire l'elenco delle regole

Apri la pagina delle regole, per esempio **Monitor → Regole → Regole etichette**.

### Selezionare Run Now

Apri il menu **⋯** alla fine della riga della regola e seleziona **Esegui ora**, oppure seleziona **Visualizza** e poi **Esegui ora** nella pagina della regola. Una finestra di dialogo dice cosa farà l'esecuzione.

### Decidere se avvisare i nuovi proprietari

Per una regola per proprietari, scegli se attivare **Avvisa i proprietari aggiunti da questa esecuzione**. È disattivato per impostazione predefinita e ha effetto solo quando la regola stessa ha **Notifica ai proprietari** attivo. Un proprietario riceve un avviso per ogni risorsa a cui viene aggiunto.

### Avviare la regola

Seleziona **Esegui regola** e tieni aperta la finestra di dialogo. In un progetto grande, la finestra mostra a che punto è l'esecuzione.

### Leggere il resoconto

Al termine dell'esecuzione, la finestra indica a quante risorse corrispondeva la regola, quante ne ha cambiate e quante avevano già ciò che la regola aggiunge.
:::

## Eseguire più regole

Seleziona le regole nella tabella, apri il menu delle azioni di gruppo e scegli **Esegui ora**. Le regole selezionate vengono eseguite una dopo l'altra.

- I proprietari aggiunti da un'esecuzione di gruppo non vengono mai avvisati. Per avvisarli, esegui invece una regola singola.
- Una regola che non può essere eseguita (per esempio perché è disabilitata) viene elencata con il motivo, e le altre regole vengono eseguite comunque.

## Cosa fa un'esecuzione

- **Aggiunge soltanto.** Si aggiungono etichette e proprietari, le risorse diventano private. Non si toglie nulla e nulla diventa pubblico, quindi eseguire di nuovo una regola è sicuro: la seconda esecuzione riferisce che tutto era già applicato.
- **Ogni risorsa del progetto viene valutata**, compresi gli incidenti e gli avvisi risolti.
- **I proprietari esistenti vengono saltati**, mai aggiunti due volte.
- **Vengono aggiunte solo le etichette del tuo progetto.** Un'etichetta indicata dalla regola che non fa più parte delle etichette del tuo progetto viene saltata, e le altre etichette della regola vengono aggiunte comunque. Lo stesso vale quando una regola viene eseguita su una nuova risorsa.
- **La regola viene applicata come alla creazione**, comprese le etichette e i proprietari ereditati dai monitor, dagli host e dai servizi di un incidente. Se la risorsa ha un feed delle attività, il feed registra quale regola l'ha cambiata.
- **Le regole disabilitate non vengono eseguite.** Abilita prima la regola.
- **Le regole dei monitor delle pagine di stato** aggiungono i monitor a cui corrispondono e tolgono quelli che avevano aggiunto e a cui non corrispondono più. I monitor aggiunti a mano alla pagina non vengono mai toccati.
- **Una singola esecuzione copre fino a 100.000 risorse.** In un progetto più grande l'esecuzione si ferma lì e lo dice: scegli **Continua** nella finestra di dialogo per proseguire con il resto. Le regole eseguite dal menu delle azioni di gruppo percorrono tutto il progetto.

## Passaggi successivi

:::cards
- [Regole per etichette e proprietari](/docs/configuration/label-and-owner-rules): Scrivere le regole che un'esecuzione applica.
- [Importare ed esportare regole per etichette](/docs/configuration/label-rule-import-export): Portare prima le regole per etichette da un altro progetto.
- [Impostazioni e automazione degli incidenti](/docs/incidents/settings): Le regole degli incidenti, comprese le regole di privacy.
:::

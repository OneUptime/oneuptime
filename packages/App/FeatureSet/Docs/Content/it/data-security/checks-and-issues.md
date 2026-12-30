# Controlli e problemi di Sicurezza dei dati

Sicurezza dei dati esegue 35 controlli su ogni archivio, in nove gruppi. Un controllo legge ciò che si sa di un archivio - come è configurato, cosa vi è stato trovato, chi può raggiungerlo, dove si trova - e viene superato, non viene superato o non può stabilirlo. Un controllo non superato apre un problema su quell'archivio, e il problema si chiude da solo quando il controllo viene superato. Questa pagina elenca ogni controllo, come si calcolano la gravità e il punteggio di rischio di un problema, e cosa succede a un problema nel corso della sua vita. Eventi di sicurezza, Network Flows e Cassaforte indirizzi di sicurezza sono di OneUptime, che li conserva per la tua sicurezza: dichiarati, mai scansionati né controllati (vedi [Archivi che OneUptime conserva per la tua sicurezza](/docs/data-security/compliance#archivi-che-oneuptime-conserva-per-la-tua-sicurezza)).

:::cards
- [Come decide un controllo](#come-decide-un-controllo): Superato, non superato o non può stabilirlo, e quanto è grave un fallimento.
- [Tutti i controlli](#tutti-i-controlli): Tutti i 35, con cosa verifica ciascuno e come correggerlo.
- [Punteggio di rischio](#punteggio-di-rischio): Come vengono ordinati i problemi all'interno di una gravità.
- [Cosa succede a un problema](#cosa-succede-a-un-problema): Aperto, risolto, accettato, non è un problema, come è stato risolto ciascuno e le correzioni seguite fino in produzione.
- [L'analisi di OneUptime AI](#lanalisi-di-oneuptime-ai): Se un problema è reale, cosa mette a rischio, cosa romperebbe la correzione e la via più breve verso la correzione.
- [Correggi da qui](#correggi-da-qui): Chiudi un'esposizione, o attiva una protezione mancante, con un clic.
- [Problemi con una sola causa](#problemi-con-una-sola-causa): I problemi causati da uno stesso errore, raggruppati, e la loro causa corretta una volta sola.
:::

## Come decide un controllo

Ogni controllo legge delle informazioni su un archivio e risponde in uno di quattro modi:

| Risposta | Cosa significa | Cosa succede al problema |
| --- | --- | --- |
| Superato | Il controllo non trova nulla che non va. | Un problema aperto o accettato viene risolto. |
| Non superato | Il controllo trova il problema, e dice in una frase cosa ha visto: la prova del problema. | Si apre un problema, oppure quello aperto viene aggiornato. |
| Non può stabilirlo | Non è stato possibile leggere un'informazione: un permesso che il ruolo non ha, una chiamata non riuscita. | Non cambia nulla: un problema aperto resta aperto, perché nessuno può concludere che un problema sia risolto quando OneUptime non ha potuto guardare. |
| Non si applica | Il tipo di archivio non ha un'impostazione del genere. | Un problema aperto viene risolto. |

Un fatto che non si può conoscere da dove è stato letto non viene nemmeno indovinato: se Internet raggiunge un archivio interrogato dall'interno della tua rete, o se l'utente anonimo di un cluster può scrivere, cosa che solo una scrittura direbbe. Il suo controllo non può stabilirlo, e quella riga della **Configurazione** dell'archivio indica **Non verificabile**.

### La gravità segue i dati

Lo stesso problema conta di più su dati più sensibili. Ogni controllo indica una gravità per ogni livello di sensibilità, e un problema prende quella del suo archivio: un bucket pubblico di numeri di carta è Critico, un bucket pubblico di immagini del sito web solo Basso. Un trattino significa nessun problema. La sensibilità di un archivio deriva dai suoi risultati (vedi [Tipi di dati sensibili](/docs/data-security/data-types#sensibilità)), quindi i campioni di contenuto rendono corrette le gravità.

Alcuni controlli impostano invece la gravità in base a ciò che hanno visto. **Contiene segreti** è Alto su qualsiasi archivio, e Critico su un archivio pubblico o condiviso con altri account.

## Tutti i controlli

La gravità è indicata per i dati di livello Ristretto, Confidenziale, Interno e Pubblico, in quest'ordine. La pagina di ogni problema mostra la correzione completa per il suo archivio - i passaggi nella console, il comando CLI e, dove è adatto, il Terraform - con il nome e la regione dell'archivio già compilati.

### Esposizione

| Controllo | Si applica a | Cosa verifica | Gravità | Come correggere |
| --- | --- | --- | --- | --- |
| Chiunque su Internet può leggerlo (`public-read`) | Archiviazione di oggetti, Warehouse, Ricerca | La policy, l'ACL o i binding IAM dell'archivio permettono a chiunque di leggerne i dati senza effettuare l'accesso. | Critico / Critico / Alto / Basso | Rimuovi ogni concessione ai principal anonimi o a tutti gli utenti autenticati. I file che devono essere pubblici vanno in un archivio contrassegnato come **Pubblico per scelta** che non contiene nient'altro. |
| Chiunque su Internet può modificarlo (`public-write`) | Archiviazione di oggetti, Warehouse, Ricerca | La policy, l'ACL o i binding IAM dell'archivio permettono a chiunque di scriverne o eliminarne i dati. | Critico / Critico / Critico / Alto | Rimuovi ogni concessione di scrittura o eliminazione ai principal anonimi o a tutti gli utenti autenticati. |
| L'accesso pubblico non è bloccato (`public-access-not-blocked`) | AWS S3 Bucket | S3 Block Public Access non è completamente attivo per il bucket o per il suo account, quindi una sola modifica alla policy può renderlo pubblico. | Alto / Medio / Basso / — | Attiva tutte e quattro le impostazioni di Block Public Access per il bucket. |
| Il database accetta connessioni da Internet (`internet-reachable`) | Database, Warehouse, Ricerca, Cache | Il database ha un endpoint pubblico o l'accesso dalla rete pubblica attivato. | Alto / Alto / Medio / Basso | Disattiva l'endpoint pubblico, e raggiungi il database tramite una rete privata o un bastion host. |
| Il suo firewall lascia entrare ogni indirizzo (`open-to-all-addresses`) | Database, Warehouse, Ricerca, Cache | Una regola del firewall o una rete autorizzata consente 0.0.0.0/0 o l'intero intervallo di indirizzi. | Critico / Critico / Alto / Medio | Sostituisci la regola che consente tutto con gli indirizzi o le reti che hanno bisogno di accesso. |
| Un suo snapshot può essere ripristinato da chiunque (`snapshot-public`) | Database, Snapshot | Uno snapshot del database è condiviso pubblicamente, quindi qualsiasi account cloud può ripristinarne una copia completa. | Critico / Critico / Critico / Alto | Rendi privato lo snapshot. |
| Un suo snapshot è condiviso con altri account (`snapshot-shared-externally`) | Database, Snapshot | Uno snapshot del database è condiviso con account esterni a quelli collegati. | Alto / Alto / Medio / Basso | Interrompi la condivisione dello snapshot con gli account che non dovrebbero averlo. |
| Account esterni alla tua organizzazione possono raggiungerlo (`shared-with-external-accounts`) | Ogni archivio tranne la telemetria | La policy dell'archivio concede l'accesso ad account, tenant o progetti che non sono collegati a OneUptime. | Alto / Alto / Medio / Basso | Esamina ogni principal esterno, e rimuovi quelli che non hanno bisogno di accesso. |
| Chiunque lo raggiunga può leggerlo senza credenziali (`readable-without-credentials`) | Ricerca | Ha risposto a OneUptime senza credenziali: chiunque possa raggiungere il suo indirizzo può leggerne i dati, e modificarli se non ha alcun controllo degli accessi. | Critico / Alto / Medio / Basso | Attiva la sicurezza del cluster, togli ogni ruolo al suo utente anonimo e dai a ogni applicazione il suo utente in sola lettura. Un cluster che accetta scritture senza credenziali è Critico su dati Ristretto e Confidenziale, e Alto su qualsiasi altro. |

### Cifratura

| Controllo | Si applica a | Cosa verifica | Gravità | Come correggere |
| --- | --- | --- | --- | --- |
| I suoi dati non sono cifrati a riposo (`not-encrypted-at-rest`) | Ogni archivio tranne la telemetria | La cifratura dello storage è disattivata. | Alto / Medio / Basso / — | Attiva la cifratura a riposo. Un'istanza RDS non può essere cifrata sul posto: ripristina una copia cifrata del suo snapshot. |
| I dati di livello Ristretto non sono cifrati con una tua chiave (`no-customer-managed-key`) | Ogni archivio tranne la telemetria | L'archivio contiene dati di livello Ristretto ma è cifrato con la chiave predefinita del provider, non con una gestita dal cliente. | Medio / — / — / — | Cifra l'archivio con una chiave che gestisci nel tuo servizio di chiavi. |
| Le connessioni non cifrate sono consentite (`encryption-in-transit-not-enforced`) | Ogni archivio tranne la telemetria | L'archivio accetta connessioni che non usano TLS. | Alto / Medio / Basso / — | Richiedi TLS per ogni connessione. Su S3, nega ogni richiesta in cui `aws:SecureTransport` è false. |
| Accetta TLS precedenti alla 1.2 (`weak-tls`) | Ogni archivio tranne la telemetria | La versione minima di TLS è 1.0 o 1.1. | Medio / Medio / Basso / — | Imposta la versione minima di TLS a 1.2 o successiva. |

### Ripristino

| Controllo | Si applica a | Cosa verifica | Gravità | Come correggere |
| --- | --- | --- | --- | --- |
| Non ha backup, o li conserva per meno di 7 giorni (`no-backups`) | Database, Warehouse | I backup automatici sono disattivati, o conservati per meno di 7 giorni. | Alto / Medio / Basso / — | Attiva i backup automatici, e conservali per almeno 7 giorni. |
| Il ripristino point-in-time è disattivato (`no-point-in-time-recovery`) | AWS DynamoDB Table, Azure Cosmos DB Account | La tabella o il database non può essere ripristinato a un momento precedente a un errore. | Medio / Basso / — / — | Attiva il ripristino point-in-time. |
| Può essere eliminato in un solo passaggio (`deletion-protection-off`) | Database, Warehouse | La protezione dall'eliminazione è disattivata. | Medio / Basso / — / — | Attiva la protezione dall'eliminazione. |
| I file eliminati o sovrascritti non possono essere recuperati (`deleted-data-not-recoverable`) | Archiviazione di oggetti | Il versioning e l'eliminazione temporanea sono entrambi disattivati. | Medio / Basso / — / — | Attiva il versioning o l'eliminazione temporanea. |

### Visibilità

| Controllo | Si applica a | Cosa verifica | Gravità | Come correggere |
| --- | --- | --- | --- | --- |
| Nessuno saprebbe chi lo ha letto (`access-not-logged`) | Ogni archivio tranne la telemetria | Le letture dell'archivio non vengono registrate: nessun log di accesso, nessun log di audit sull'accesso ai dati. | Alto / Medio / Basso / — | Attiva il logging di accesso o di audit per le letture: i log di accesso al server S3 o gli eventi di dati CloudTrail, i log di diagnostica StorageRead di Azure, i log di audit Data Access di Cloud Storage. |

### Accesso

| Controllo | Si applica a | Cosa verifica | Gravità | Come correggere |
| --- | --- | --- | --- | --- |
| Chiunque abbia la chiave dell'account può leggere tutto (`shared-key-access`) | Azure Storage Account | L'account di archiviazione consente l'accesso con chiave condivisa, che aggira Microsoft Entra ID e non lascia una traccia di audit per persona. | Medio / Basso / — / — | Sposta le applicazioni su Microsoft Entra ID, poi disattiva l'accesso con chiave dell'account di archiviazione. |
| Gli oggetti possono avere regole di accesso proprie (`object-acls-enabled`) | AWS S3 Bucket, Google Cloud Storage Bucket | Le ACL degli oggetti sono attive, quindi un oggetto può essere reso pubblico mentre il bucket sembra privato. | Basso / Basso / — / — | Su S3, imposta Object Ownership su Bucket owner enforced. Su Cloud Storage, attiva l'accesso uniforme a livello di bucket. |
| Più di 25 identità possono leggere dati di livello Ristretto (`many-readers`) | Ogni archivio tranne la telemetria | Più identità di quante la maggior parte dei team riesca a esaminare hanno accesso in lettura all'archivio. | Medio / — / — / — | Apri la pagina **Chi può accedervi** dell'archivio, e rimuovi gli accessi inutilizzati o più ampi del necessario. |
| Identità inutilizzate da 90 giorni possono ancora raggiungerlo (`unused-access`) | Ogni archivio tranne la telemetria | Ruoli e utenti non usati da 90 giorni hanno ancora accesso ai dati sensibili dell'archivio. | Medio / Basso / — / — | Apri la pagina **Chi può accedervi** dell'archivio, dove sono contrassegnati **Non usata da 90 giorni**, e rimuovi l'accesso che a ciascuno non serve più. |

### Igiene dei dati

| Controllo | Si applica a | Cosa verifica | Gravità | Come correggere |
| --- | --- | --- | --- | --- |
| Contiene segreti (`secrets-stored`) | Ogni archivio tranne la telemetria | Nei dati dell'archivio sono stati trovati password, chiavi API, token o chiavi private. | Alto / Alto / Alto / Alto | Ruota ogni segreto trovato, come se fosse trapelato. Sposta i segreti in un secret manager ed eliminali dall'archivio. |
| Sono conservati codici di sicurezza delle carte (`card-security-codes-stored`) | Ogni archivio tranne la telemetria | Sono stati trovati codici CVV o CVC. PCI DSS vieta di conservarli dopo l'autorizzazione di un pagamento, cifrati o no. | Critico / Critico / Critico / Critico | Ferma il codice che li scrive, elimina i codici conservati, e verifica che non ne restino nei backup. |
| I numeri di carta sono conservati in forma leggibile (`card-numbers-readable`) | Ogni archivio tranne la telemetria | Sono stati trovati numeri di carta completi in forma leggibile. PCI DSS richiede che siano illeggibili ovunque siano conservati. | Alto / Alto / Alto / Alto | Tokenizza i numeri di carta con il tuo provider di pagamento, o cifrali a livello di campo, ed elimina le copie leggibili. |
| Le password sono conservate in chiaro (`plaintext-passwords`) | Ogni archivio tranne la telemetria | Un campo password contiene valori che non sono hash di password (bcrypt, argon2, scrypt o PBKDF2). | Critico / Critico / Critico / Critico | Esegui l'hash delle password con bcrypt, scrypt o argon2, migra quelle conservate, e fai reimpostare la password a ogni account. |
| Dati di produzione sono stati copiati in un archivio non di produzione (`production-data-in-non-production`) | Ogni archivio tranne la telemetria | Valori trovati in un archivio di produzione sono stati trovati anche qui, in un archivio di sviluppo, di test o di staging. | Alto / Medio / — / — | Sostituisci la copia con dati mascherati o sintetici, ed elimina i dati reali dall'archivio non di produzione. |
| Dati sensibili che nessuno usa da 90 giorni (`stale-sensitive-data`) | Ogni archivio tranne la telemetria | L'archivio contiene dati sensibili e da 90 giorni nessun servizio è stato visto usarlo. | Medio / Basso / — / — | Conferma che i dati non servono più, poi archiviali con una data di conservazione, o eliminali. |
| Una nuova colonna contiene dati personali (`new-personal-data-column`) | Ogni archivio tranne la telemetria | Una colonna aggiunta negli ultimi 14 giorni ha un nome che indica che contiene dati personali. | Alto / Alto / Medio / Medio | Conferma che la colonna debba contenere questi dati, e registra perché. Se non dovrebbe, eliminala o smetti di scriverci. |
| Questo archivio sensibile non ha un proprietario (`no-owner`) | Ogni archivio | L'archivio contiene dati sensibili e non ha un proprietario. | Medio / Basso / — / — | Aggiungi un proprietario nella pagina **Proprietari** dell'archivio, o una regola del proprietario che corrisponda ai suoi tag. |

Se un archivio è ancora usato lo dicono le tracce dei tuoi servizi: l'ultima chiamata verso di esso che mostrano è l'**Ultima attività** nella **Panoramica** dell'archivio. `stale-sensitive-data` non può stabilirlo per un archivio che nessun servizio è mai stato visto chiamare, né per alcun archivio quando da una settimana le tue tracce non mostrano chiamate a un database o a un host esterno.

### Telemetria

| Controllo | Si applica a | Cosa verifica | Gravità | Come correggere |
| --- | --- | --- | --- | --- |
| Dati sensibili stanno arrivando nella tua telemetria (`sensitive-data-in-telemetry`) | Telemetria | Log, tracce, metriche, eccezioni, replay o conversazioni IA contengono dati sensibili che nessuna regola maschera all'ingestione. | Alto / Medio / Basso / — | Premi **Ripulisci** su ogni risultato per mascherare i dati all'ingestione, poi correggi il codice che li scrive. |
| Segreti stanno arrivando nella tua telemetria (`secrets-in-telemetry`) | Telemetria | Password, chiavi API o token compaiono in log, tracce, metriche, eccezioni o conversazioni IA. | Critico / Critico / Critico / Critico | Ruota prima il segreto, poi premi **Ripulisci** e correggi il codice che lo scrive. |

### Residenza

| Controllo | Si applica a | Cosa verifica | Gravità | Come correggere |
| --- | --- | --- | --- | --- |
| I dati sono conservati fuori dalle regioni in cui possono risiedere (`residency-violation`) | Ogni archivio tranne la telemetria | La regione dell'archivio, o una regione in cui vengono replicati i suoi dati, viola una regola di residenza. | Alto / Alto / Medio / — | Sposta i dati in una regione consentita, o smetti di copiarli nell'altra. Se il trasferimento è lecito, accetta il problema e registra il motivo. |

### IA

| Controllo | Si applica a | Cosa verifica | Gravità | Come correggere |
| --- | --- | --- | --- | --- |
| Dati sensibili vengono inviati a un provider di IA (`sensitive-data-to-ai`) | Conversazioni IA | Le conversazioni IA registrate in OneUptime portano dati sensibili a un provider di modelli. | Critico / Alto / Basso / — | Oscura i valori sensibili prima che i prompt vengano inviati, o invia queste chiamate a un modello che ospiti tu. |
| Dati di livello Ristretto si trovano in un archivio usato per l'IA (`sensitive-data-in-ai-store`) | Ogni archivio tranne la telemetria | Un archivio taggato come dati di addestramento o di retrieval per l'IA contiene dati di livello Ristretto. | Alto / Medio / — / — | Rimuovi o maschera i dati di livello Ristretto prima che vengano usati per addestrare un modello o per fornirgli contesto. |

## Punteggio di rischio

La gravità dice quanto è grave un problema. Il punteggio di rischio, da 0 a 100, ordina i problemi di una stessa gravità, in base a ciò che rende peggiore lo stesso problema:

```text
risk = severity + 10 × exposure + 6 × volume + 5 × activity + 4 × production, at most 100
```

| Fattore | Punti |
| --- | --- |
| Gravità | 75 per Critico, 50 per Alto, 25 per Medio, 0 per Basso |
| Esposizione | 10 per Pubblico, 8 per Altri account, 6 per Raggiungibile da Internet, 3 per Sconosciuto, Non ancora verificato o Non verificabile, 0 per Privato |
| Volume | Fino a 6, in base ai record sensibili stimati dell'archivio su scala logaritmica: 1 per 10 record, 3 per 1.000, 5 per un milione, 6 per dieci milioni o più |
| Attività | 5 quando Security Operations ha visto rilevamenti sull'archivio nell'ultima settimana |
| Produzione | 4 per un archivio in produzione |

Gli extra aggiungono al massimo 25 punti, quindi un problema non ottiene mai un punteggio inferiore a quello di un problema di gravità più bassa. Un bucket pubblico di produzione con un milione di record di dati di livello Ristretto ottiene 75 + 10 + 5 + 4 = 94 per un problema Critico. Ogni problema elenca i fattori che hanno aumentato il suo punteggio, con i loro punti, e l'archivio mostra il punteggio del suo problema aperto peggiore.

L'ambiente di un archivio - Produzione, Staging, Development, Test o Sconosciuto - deriva dai suoi tag (`env`, `environment`, `stage`, `tier` e simili) oppure, in loro assenza, dalle parole nel suo nome, come `prod`, `staging`, `dev` o `qa`. Impostalo sull'archivio quando nessuno dei due lo indica.

## Cosa succede a un problema

```mermaid title="La vita di un problema"
stateDiagram-v2
    state "Aperto" as Open
    state "Accettato" as Accepted
    state "Risolto" as Resolved
    state "Non è un problema" as NotAnIssue
    [*] --> Open: Un controllo non<br/>viene superato
    Open --> Resolved: Il controllo<br/>viene superato
    Open --> Accepted: Qualcuno accetta<br/>il rischio
    Open --> NotAnIssue: Qualcuno dice che<br/>non è un problema
    Accepted --> Open: L'accettazione<br/>scade
    Accepted --> Resolved: Il controllo<br/>viene superato
    Resolved --> Open: Il controllo non viene<br/>di nuovo superato
```

OneUptime apre, aggiorna e risolve i problemi man mano che i controlli vengono eseguiti. Ciò che una persona fa con un problema è decidere cosa succede dopo:

| Stato | Come ci arriva | Cosa segue |
| --- | --- | --- |
| **Aperto** | Il suo controllo ora non viene superato sull'archivio. | Conta nella Panoramica, nel riepilogo dell'archivio e nella conformità, finché il controllo non viene superato. |
| **Risolto** | Il suo controllo è stato superato in un'esecuzione successiva, non si applica più o è stato disattivato, oppure il suo archivio è stato archiviato. Una persona può anche scegliere **Segna come risolto**: l'archivio viene subito controllato di nuovo. | Indica come è stato risolto (vedi sotto). Si riapre se il controllo non viene di nuovo superato, e il problema conta quante volte si è riaperto. |
| **Accettato** | Una persona ha scelto **Accetta il rischio**, con un **Motivo** e una data in **Accettato fino al**, al massimo a un anno di distanza. | Resta chiuso fino a quella data, poi si riapre se il controllo continua a non essere superato. Accettalo di nuovo allora, se il motivo vale ancora. |
| **Non è un problema** | Una persona ha scelto **Non è un problema** e ha detto perché in **Motivo**: il risultato era sbagliato. | Resta chiuso, anche mentre il controllo non viene superato, e conserva il motivo. **Riapri** lo riporta ad Aperto. |

I Membri della sicurezza, gli Amministratori della sicurezza, gli Amministratori del progetto e i Proprietari del progetto possono cambiare lo stato di un problema, e assegnarlo a una persona o a un team con **Assegna**. Ogni modifica viene scritta nella **Cronologia** del problema: quando si è aperto, ogni cambio di gravità, ogni cambio di stato e chi lo ha fatto, le nuove verifiche richieste, e cosa hanno fatto le integrazioni.

Un problema che si riapre mantiene la sua cronologia. I rischi accettati vengono riesaminati ogni giorno, così un'accettazione scade puntuale anche quando non è stato scansionato nulla.

### Come è stato risolto

Un problema risolto indica come, in cima alla sua pagina e nell'elenco dei problemi, che si può filtrare in base a questo sotto **Risoluzione**:

| Risoluzione | Cosa significa |
| --- | --- |
| **Corretto nel codice** | La pull request di una correzione del codice è stata rilasciata, e la nuova versione del servizio non scrive più i dati. Il problema indica quale e quando: «Corretto nella pull request #482, distribuito nella versione 2.4.1, verificato». |
| **Corretto nel codice dell'infrastruttura** | Una pull request al Terraform, CloudFormation o Bicep che dichiara l'archivio è stata unita, e l'archivio ha superato il suo controllo una volta applicata la modifica. |
| **Corretto da qui** | Un'azione di risposta ([Correggi da qui](#correggi-da-qui)) ha modificato l'archivio, e il suo controllo è stato superato dopo. |
| **Contenuto in fase di acquisizione** | Ogni risultato di un problema di telemetria viene nascosto da una regola di pulizia prima di essere conservato. Questa non è una correzione: il codice scrive ancora i dati, su stdout e in ogni altro luogo a cui il servizio invia la sua telemetria. Il problema lo segnala in ambra, con ciò che la regola ha cambiato nell'ultima settimana, e offre **Correggi il codice**. |
| **Controllo superato** | Il suo controllo viene superato senza alcuna modifica da parte di OneUptime. |
| **Risolto da una persona** | Qualcuno ha scelto **Segna come risolto**. L'archivio viene subito controllato di nuovo, e il problema si riapre se il suo controllo non viene ancora superato. |
| **Non più controllato** | Il suo controllo è stato disattivato, o non si applica più all'archivio. |
| **Archivio dati archiviato** | Il suo archivio non c'è più nella sua origine. |

La Panoramica conta i problemi corretti alla fonte separatamente dalle fughe solo contenute all'ingestione, e **Nella tua telemetria** mantiene visibile un risultato contenuto, contrassegnato come **Ripulito**, finché il codice non smette di scriverlo.

### Correzioni seguite fino in produzione

Una pull request che OneUptime AI ha aperto per un problema (**Correggi con l'IA**, o una sola pull request per un [gruppo di problemi](#problemi-con-una-sola-causa)) non ha ancora corretto nulla quando viene unita. OneUptime la segue finché la produzione non lo dimostra:

- **Una fuga nel codice.** OneUptime attende un deploy registrato del servizio che contenga l'unione, poi osserva la sua nuova versione. Dove una regola di pulizia nasconde i dati, la regola non deve modificare alcun valore in quella versione; dove nessuna regola lo fa, nessun record di quella versione può contenere i dati nei punti in cui sono stati trovati. La nuova versione deve anche restare in esecuzione per un giorno e inviare almeno tanti log o span quanti ne ha inviati la vecchia nell'ora in cui la fuga è stata vista l'ultima volta. A quel punto il problema è **Corretto nel codice**. Un solo valore modificato, o un solo record che contiene ancora i dati, significa che la correzione non ha fermato la fuga, e su una versione che invia troppo poco in una settimana non si può dire nulla. I deploy vengono abbinati in base al loro commit: registrali con `oneuptime deploy`, oppure invia `vcs.ref.head.revision` (vedi [Deploy e modifiche](/docs/telemetry/change-events)).
- **Una fuga nelle metriche o nei Session Replay.** Si dimostra allo stesso modo, dalla versione che ha scritto ogni record: i punti dati di una metrica la indicano tra i loro attributi, i log e gli span del browser di un'applicazione RUM dalla release per cui sono state caricate le sue source map, e le sue sessioni dalla versione dell'app che invia il registratore delle sessioni. I dati di una metrica che una regola della pipeline rimuove, o di cui scarta i punti, non lasciano nulla da leggere, quindi quella fuga non si può valutare; una regola **Oscura attributo** lascia da leggere il suo valore sostitutivo.
- **La configurazione di un archivio.** Quando la pull request viene unita, i suoi archivi vengono riletti subito. Ogni problema il cui controllo viene superato dopo è **Corretto nel codice dell'infrastruttura**. Se un archivio non supera ancora il suo controllo quando viene riletto un giorno dopo l'unione, la correzione è stata **unita, non applicata**: i proprietari dell'archivio e la persona che ha chiesto la pull request ricevono un'email, una sola volta, e le cronologie del problema e dell'archivio lo riportano. Di solito manca un apply.
- **La regola di pulizia resta.** Dopo una correzione del codice verificata, la regola di pulizia che ha contenuto la fuga rimane, così una regressione viene nascosta appena arriva. Il problema indica che la regola non ha cambiato nulla dalla correzione, e offre **Rimuovi regola**.
- **Una regressione.** Una correzione verificata continua a essere osservata: quando una regola mantenuta torna a modificare valori, o la scansione ritrova i dati, il problema si riapre e indica quale versione li ha riportati. Resta aperto finché non viene corretto di nuovo, anche mentre una regola nasconde i dati.

Ogni passaggio compare nella **Cronologia** del problema e in quella dell'archivio, e Risultati IA conta le correzioni verificate per tipo (vedi [Come se la cava OneUptime AI](/docs/ai/ai-sre#come-se-la-cava-oneuptime-ai)).

### Collegare la tua pull request

Una correzione che hai scritto tu viene seguita allo stesso modo. Nella pagina del problema, **Collega pull request** prende l'indirizzo di una pull request in un repository collegato in **Codice** (su GitHub, GitLab, Forgejo o Gitea), e il problema la elenca in **Pull request collegate**, indicando se è stata unita. OneUptime la segue fino all'unione, al deploy che la rilascia e alla prova della produzione, come sopra, e il problema si risolve nominandola. Ogni passaggio compare nella **Cronologia** del problema. Una pull request chiusa senza unione non viene più seguita, e rimuoverla dal problema ne ferma il monitoraggio. Chiunque abbia aperto il problema vede una pull request collegata o rimossa, la sua unione, il suo deploy e la prova della produzione man mano che avvengono, senza ricaricare, se può leggere le pull request collegate del problema.

Chi può modificare il problema può collegarne una, in un repository che può leggere in **Codice**. Un problema ne accetta fino a 10. Un indirizzo che non è di nessuna pull request, un repository non collegato o che non può leggere, una pull request chiusa senza unione o già collegata, e un problema il cui rischio è stato accettato o che non è un problema vengono rifiutati, ciascuno spiegando perché.

## L'analisi di OneUptime AI

Finché **Lavora sui nuovi problemi** è attivo in **Sicurezza dei dati → IA**, OneUptime AI analizza da sola ogni problema nuovo o riaperto di gravità Critica o Alta, prima che qualcuno lo apra; le tue regole IA di Sicurezza dei dati possono sceglierne altri. Qualsiasi problema può essere analizzato dalla sua pagina con **Analizza il problema**. L'analisi apre la **Panoramica** del problema, sotto **Analisi di OneUptime AI**, e risponde in base a ciò che Sicurezza dei dati sa:

- se è reale: **Reale**, **Probabilmente voluto**, **Probabilmente un rilevamento errato** o **Impossibile stabilirlo**, e perché;
- cosa mette a rischio: i dati e circa quanti record, chi può raggiungerli, le loro copie in altri archivi e i casi di sicurezza che li riguardano;
- cosa romperebbe la correzione: i servizi visti usare l'archivio, le identità che hanno usato il loro accesso negli ultimi 90 giorni e le concessioni che la correzione rimuove e che qualcosa usa ancora;
- la via più breve verso la correzione: cosa lo contiene ora, il codice che dichiara l'archivio e chi dovrebbe occuparsene.

Ogni riga nomina i fatti su cui si basa, elencati sotto da un pulsante come **Mostra i 3 fatti su cui si basa**. Una riga che non si basa su alcun fatto viene scartata, un verdetto il cui motivo non si basa su nessuno è **Impossibile stabilirlo**, e un archivio di dati ristretti non è mai **Probabilmente voluto** sulla sola parola di OneUptime AI. Una riga che si basa su qualcosa che non puoi leggere, come chi può raggiungere l'archivio, ti viene nascosta, e lo dice.

OneUptime AI non modifica mai il problema: stato e gravità restano al suo controllo e a te. Per **Probabilmente voluto** offre **Accetta il rischio** con il motivo già scritto, e **Pubblico per scelta** per un archivio pubblico; per **Probabilmente un rilevamento errato**, **Non è un problema** con il motivo già scritto. Nulla cambia finché non scegli.

L'analisi viene conservata sul problema, con una voce nella sua **Cronologia** ogni volta che viene scritta, nella lingua scelta dalla maggior parte dei membri del tuo progetto (**Analizza di nuovo** la scrive nella tua). Viene riscritta solo quando cambia ciò su cui si basa, quindi aprire il problema non chiede nulla a OneUptime AI; **Analizza di nuovo** chiede comunque. **Problemi** filtra e mostra i problemi per **Verdetto di OneUptime AI**. Cosa invia, e cosa non invia mai, è in [OneUptime AI in Sicurezza dei dati](/docs/data-security/ai). Con l'IA disattivata, non c'è analisi.

## Correggi da qui

Un problema aperto che una sola modifica alle impostazioni di un archivio corregge - un bucket pubblico, uno snapshot condiviso, un bucket i cui file eliminati non si possono recuperare - può essere corretto dalla sua pagina. Sopra i passaggi della console, **Correggi da qui** propone la modifica che lo corregge:

| Il problema | Il suo archivio | Il pulsante | Cosa cambia |
| --- | --- | --- | --- |
| `public-read`, `public-write` o `public-access-not-blocked` | Un bucket S3, un account di archiviazione Azure o un bucket Cloud Storage | **Blocca l'accesso pubblico** | Attiva le quattro impostazioni di Block Public Access del bucket, disattiva l'accesso anonimo ai blob dell'account di archiviazione, o applica la prevenzione dell'accesso pubblico del bucket |
| `snapshot-public` o `snapshot-shared-externally` | Uno snapshot RDS, un database RDS, o un cluster Aurora o DocumentDB | **Revoca la condivisione** | Interrompe la condivisione dello snapshot, o di ogni snapshot manuale condiviso del database, con tutti e con gli account esterni a quelli che hai collegato |
| `deleted-data-not-recoverable` | Un bucket S3 o un bucket Cloud Storage | **Attiva il controllo delle versioni** | Conserva la versione precedente di ogni oggetto sovrascritto o eliminato, finché una regola del ciclo di vita non la rimuove |
| `deleted-data-not-recoverable` | Un account di archiviazione Azure | **Attiva l'eliminazione temporanea** | Conserva i blob e i contenitori eliminati per 14 giorni, così da poterli ripristinare |
| `object-acls-enabled` | Un bucket S3 | **Disattiva le ACL degli oggetti** | Imposta Object Ownership su Bucket owner enforced, così solo la policy del bucket decide chi lo legge |
| `object-acls-enabled` | Un bucket Cloud Storage | **Attiva l'accesso uniforme** | Attiva l'accesso uniforme a livello di bucket, così solo la policy IAM del bucket decide chi lo legge |
| `encryption-in-transit-not-enforced` o `weak-tls` | Un account di archiviazione Azure | **Richiedi il trasferimento sicuro** | Attiva il trasferimento sicuro e imposta la versione minima di TLS a 1.2, così l'account accetta solo HTTPS con TLS 1.2 o successivo |
| `no-point-in-time-recovery` | Una tabella DynamoDB | **Attiva il ripristino point-in-time** | Permette di ripristinare la tabella a qualsiasi secondo degli ultimi 35 giorni |

Prima chiede conferma, dicendo cosa cambia, cosa smette di funzionare e quanto costa. Cambia le impostazioni dell'archivio, mai i suoi dati, e non cambia nulla che sia già come dovrebbe. Un archivio contrassegnato come **Pubblico per scelta** non viene mai bloccato.

Agisce tramite la connessione cloud dell'archivio, quindi la connessione deve avere **Risposta di sicurezza dei dati** attivata e il suo comando di configurazione eseguito di nuovo (vedi [Configurare Sicurezza dei dati](/docs/data-security/setup#lasciare-che-sicurezza-dei-dati-chiuda-unesposizione)). Fino ad allora il pannello dice cosa attivare. L'archivio viene controllato di nuovo subito dopo, e il problema si risolve da solo quando il suo controllo viene superato. La **Cronologia** del problema e la **Cronologia** dell'archivio dicono cosa è stato fatto, e chi l'ha fatto.

## Problemi con una sola causa

Un modulo Terraform che disattiva i log di accesso crea quaranta bucket con quaranta problemi. La sicurezza dei dati riunisce i problemi causati da uno stesso errore, così la loro causa si corregge una volta sola.

**Raggruppa per causa** in **Problemi** mostra ogni gruppo sopra l'elenco: «40 problemi, una sola causa: il modulo static-site», cosa trova il suo controllo, quanti sono corretti e quanti restano. I suoi archivi dati si aprono sotto di esso, ognuno con un link al suo problema, e i filtri dell'elenco li restringono come restringono le righe. I problemi senza gruppo sono elencati sotto i gruppi. Il raggruppamento si attiva appena un gruppo contiene cinque problemi, e il tuo browser ricorda la tua scelta.

Sono i fatti a formare un gruppo, mai OneUptime AI. I problemi di uno stesso controllo, su archivi dati di uno stesso cloud, formano un gruppo quando i loro archivi condividono uno di questi fatti, dal più forte:

| Fatto | Dove viene letto |
| --- | --- |
| Il codice che li dichiara | Un file di un repository collegato che porta il nome del modulo o dello stack nominato dai loro tag |
| Il loro stack | Il tag proprio dello stack CloudFormation, o un tag che nomina uno stack |
| Un tag | Un tag che nomina il modulo, lo stack o il componente che li ha creati, come `module` o `component` |
| Chi li ha creati | L'identità che li ha creati secondo il log delle modifiche del cloud, per gli archivi i cui tag non nominano nulla di ciò che li ha creati |
| Uno schema di nomi | Una parte dei loro nomi che pochi altri archivi hanno, come `static-site-*` |

Un gruppo contiene almeno due problemi, un problema sta al massimo in un gruppo, e un problema resta nel suo gruppo finché il suo archivio dati condivide il fatto del gruppo. Una parte del nome comune a molti dei tuoi archivi sullo stesso cloud, come il nome della tua azienda, non forma alcun gruppo. Finché **Lavora sui nuovi problemi** è attivo in **Sicurezza dei dati → IA**, OneUptime AI dà un nome a ogni gruppo a partire dai suoi fatti, come «il modulo static-site disattiva i log di accesso», e un nome che dice qualcosa che i fatti non dicono non viene tenuto. Altrimenti un gruppo prende il nome dal suo fatto.

**Correggi la causa** su un gruppo dice cosa cambia, cosa esclude e perché, prima che cambi qualcosa:

- **Una sola pull request**, per gli archivi dati dichiarati come codice: OneUptime AI modifica il modulo o il file che li dichiara, nel repository che confermi, invece di ogni archivio. La pull request elenca ogni archivio e ogni problema che corregge, e compare in **Codice** e nella **Cronologia** di ogni problema. Richiede ciò che richiede **Correggi con l'IA**: l'autorizzazione a modificare i problemi di sicurezza dei dati e un repository in cui OneUptime AI può lavorare.
- **Una sola approvazione**, per gli archivi dati creati nella console: su ciascuno, la modifica che fa [Correggi da qui](#correggi-da-qui) per il suo tipo di archivio, tramite la sua connessione cloud. Le modifiche sono elencate tipo per tipo, ognuna con ciò che cambia, ciò che smette di funzionare e quanto costa, come lo dice Correggi da qui (uno snapshot condiviso smette di essere condiviso, mentre un database smette di condividere ogni suo snapshot manuale), e una sola approvazione le fa tutte. Richiede l'autorizzazione a modificare gli archivi dati.
- **Esclusi**: un archivio contrassegnato come **Pubblico per scelta** non viene mai bloccato. Un archivio la cui analisi dice che la correzione toglierebbe un accesso che qualcosa usa ancora aspetta che tu selezioni **Correggilo comunque**. Un archivio che nessuna connessione cloud lascia modificare alla sicurezza dei dati resta alla sua console, con il motivo.

Quando un gruppo ha entrambi i tipi di archivio, un solo clic esegue entrambe le parti, e ciascuna si può escludere. Ogni problema si risolve da sé appena il suo controllo viene superato, e il gruppo dice quanti ne restano finché non ne resta nessuno. Un gruppo con tutti i problemi corretti resta nell'elenco per sette giorni.

Una correzione che OneUptime AI ha fatto per un gruppo è provata appena ogni problema che ha corretto è stato chiuso da quella correzione: per una pull request, ogni problema che elenca risolto come **Corretto nel codice dell'infrastruttura** da essa; per l'approvazione unica, ogni problema di cui ha modificato l'archivio risolto come **Corretto da qui**, dalla modifica che ha fatto. Un problema accettato, segnato come non un problema, risolto da una persona o eliminato non prova nulla, e un archivio che l'approvazione ha lasciato fuori, o che ha trovato già come deve essere, non viene atteso. [Risultati IA](/docs/ai/ai-sre#come-se-la-cava-oneuptime-ai) conta una correzione provata tra le modifiche che hanno funzionato.

OneUptime AI propone la correzione di ogni gruppo come dicono le tue regole IA di sicurezza dei dati: senza regole, la pull request ti aspetta in **Sicurezza dei dati → IA**, e una regola la cui **Correzione** è **Senza chiedere** la apre da sola. Una modifica tramite le connessioni cloud ti aspetta sempre. Ogni problema aperto a cui si riferisce una proposta lo dice nella sua **Cronologia** quando OneUptime AI propone la correzione del gruppo, e di nuovo quando qualcuno la rifiuta o scade. Una proposta più recente che ne sostituisce una ancora in attesa lo dice solo ai problemi che la precedente non aveva avvisato, e un gruppo di più di 200 problemi aperti resta in silenzio. In un caso di sicurezza dei dati, il passaggio **Fix the code with AI** di un playbook chiede la pull request del gruppo del caso, e una pull request a sé per ogni problema del caso che non è in nessun gruppo. Un problema di un gruppo lo dice sotto **Analisi di OneUptime AI**, con **Correggi la causa**.

Chi ha la lettura dei problemi di sicurezza dei dati limitata alle etichette vede ogni gruppo ridotto agli archivi dati che può leggere: i suoi numeri contano solo i problemi di quegli archivi, e prende il nome dal suo fatto come lo danno quegli archivi, mai dal nome dato da OneUptime AI, che può parlare di archivi che non può leggere. Un gruppo di cui può leggere un solo problema non viene mostrato, e quel problema resta nel suo elenco. **Correggi la causa** modifica ogni archivio creato dalla causa, quindi richiede di leggere i problemi di sicurezza dei dati di tutto il progetto: vede cosa farebbe, e perché non può farlo.

## Dove sono stati trovati i dati di un problema di telemetria

Un problema di telemetria - **Nella tua telemetria arrivano dati sensibili** o **Nella tua telemetria arrivano segreti** - indica nella sua evidenza ogni tipo di dato che nessuna regola di pulizia maschera, per esempio "2 kinds of sensitive data are not scrubbed: IP address, Ireland PPS number." La sua pagina mostra dove si trova ciascuno, sotto **Dove è stato trovato**:

- **Cosa e dove.** Ogni tipo di dato con la sua sensibilità e il punto della telemetria in cui si trova: un attributo come `attributes.user.pps`, il corpo di una riga di log, il messaggio di un'eccezione, un prompt. Sotto, quanti dei valori campionati corrispondevano, quando una scansione l'ha visto l'ultima volta e i suoi campioni mascherati. Il servizio, o l'applicazione RUM, rimanda ai suoi log, tracce, metriche, eccezioni o riproduzioni delle sessioni.
- **I record in cui sono stati visti i dati.** **Mostra i record in cui sono stati visti** mostra proprio i record in cui l'ultima scansione ha trovato i dati - ogni scansione ne conserva fino a 10 con il risultato - oppure, per un risultato di prima che le scansioni li conservassero, i record scritti nell'ora letta da quella scansione. Ognuno mostra la sua riga - una riga di log, l'attributo di uno span, il messaggio di un'eccezione, un prompt - tagliata attorno ai dati, che sono evidenziati, con ogni valore sensibile mascherato come i campioni di un risultato, e dice che cos'è il record (una riga di log e la sua gravità, uno span e il suo nome, un'eccezione e il suo tipo, una chiamata IA, una sessione, il punto dati di una metrica e la sua metrica), quando è stato scritto e quale servizio l'ha inviato. Ognuno si apre dove OneUptime lo mostra già: **Apri la traccia** centra la vista della traccia sullo span, **Apri in Log** apre proprio quella riga nell'esploratore dei log, sopra le righe del suo span nei minuti attorno, **Apri l'eccezione** mostra il gruppo dell'eccezione, **Apri la riproduzione della sessione** riproduce la sessione e **Apri in Metriche** apre l'esploratore delle metriche sulla metrica del punto, raggruppata per l'attributo sotto cui si trovano i dati. Si vedono i primi tre record, gli altri sono a un clic, e il primo risultato mostra i suoi record quando si apre la pagina. Quando la conservazione della telemetria non li tiene più, il risultato lo dice e mostra invece i suoi campioni mascherati.
- **Ripulisci.** Accanto a ogni risultato non ancora mascherato, **Ripulisci** crea la regola che lo maschera in fase di acquisizione (vedi [Ripulisci](/docs/data-security/telemetry#ripulisci)). Dove nessuna regola può farlo, come per il nome di una metrica o l'utente, i tratti e gli attributi di una sessione, dice invece perché. Sul nome di una metrica, **Scarta questa metrica** può smettere di memorizzare quelle metriche finché il codice non viene corretto (vedi [Scarta questa metrica](/docs/data-security/telemetry#scarta-questa-metrica)). Un risultato già ripulito resta nell'elenco, segnato come **Ripulito** (**Scartati** per il nome di una metrica), così vedi cosa resta. Il problema si risolve da solo non appena ogni risultato che lo causa è ripulito e l'archivio viene controllato di nuovo.

**Sicurezza dei dati > Nella tua telemetria** elenca i risultati della telemetria di ogni servizio, a partire da quelli che nessuna regola maschera. In ogni riga, **Mostra i record** apre gli stessi record accanto all'elenco, con **Ripulisci** sotto, per chi può leggere i campioni mascherati.

L'elenco contiene i risultati che il controllo conta: quelli almeno mediamente sicuri a cui è corrisposto un valore, o che una persona ha confermato, visti negli ultimi 30 giorni e non segnati come non sensibili. Qui un valore non viene mai mostrato per intero: apri il record per vederlo, il che richiede lo stesso permesso necessario per leggere quella telemetria altrove. I record sono quindi mostrati a chi può leggere i campioni mascherati - Membri della sicurezza e superiori - e può leggere i log, le tracce, le metriche, le eccezioni o le sessioni di quel servizio; i Visualizzatori della sicurezza vedono cosa è stato trovato e dove, senza campioni né record. Un valore che è solo un valore di test, un valore che il progetto consente o uno che una regola di pulizia ha già mascherato in fase di acquisizione non è una corrispondenza.

## Impostazioni dei controlli

**Sicurezza dei dati → Impostazioni → Controlli** elenca ogni controllo per gruppo, con ciò che cerca e la gravità che riceve un fallimento per ogni sensibilità. Ogni controllo si può regolare per il progetto, e ogni modifica si salva subito:

- **Il suo interruttore** disattiva il controllo, quando non si adatta al tuo modo di lavorare. I suoi problemi aperti e accettati vengono risolti, e indicano che il controllo non viene più eseguito.
- **La sua gravità** è **Per sensibilità** come impostazione iniziale, oppure un'unica gravità che riceve ogni fallimento del controllo, qualunque cosa contenga il suo archivio. Vale anche per i problemi aperti del controllo, e uno che per questo diventa Critico avvia allora il suo caso e il suo avviso (vedi [Integrazioni di Sicurezza dei dati](/docs/data-security/integrations)).

Per silenziare un controllo su un solo archivio, accetta il rischio sul problema di quell'archivio, oppure contrassegna il problema con Non è un problema. Per un risultato sbagliato, anziché un problema che non conta, contrassegna invece il risultato come non sensibile (vedi [Tipi di dati sensibili](/docs/data-security/data-types#non-sensibile-e-mai-sensibile)).

**Controlla ora** su un archivio ne rilegge la configurazione ed esegue i suoi controlli. **Scansiona ora** ne campiona il contenuto, e i suoi controlli vengono eseguiti al termine della scansione.

## Passaggi successivi

:::cards
- [Integrazioni di Sicurezza dei dati](/docs/data-security/integrations): Casi di sicurezza, avvisi ed email ai proprietari quando si apre un problema.
- [Flussi di dati, accesso e residenza](/docs/data-security/flows-access-residency): Gli accessi, le copie e le regioni che leggono diversi controlli.
- [Conformità di Sicurezza dei dati](/docs/data-security/compliance): I requisiti dei framework di cui ogni controllo è una prova.
:::

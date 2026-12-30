# Monitor server / VM

Un monitor Server / VM sorveglia una macchina tramite l'agente di infrastruttura OneUptime (`oneuptime-infrastructure-agent`), un piccolo servizio che ogni 30 secondi comunica a OneUptime CPU, memoria, dischi, carico, rete e processi in esecuzione. Questa pagina mostra come collegare l'agente a un monitor Server / VM, cosa comunica l'agente e come scrivere i criteri che decidono quando il server è online od offline.

> [!IMPORTANT]
> **Crea monitor** non offre più **Server / VM**. I monitor Server / VM che avete già continuano a funzionare, e tutto ciò che c'è in questa pagina vale per loro. Per sorvegliare un nuovo server, create invece un [monitor host](/docs/monitor/host-monitor): avvisa sulle metriche dell'host che invia il [collector OpenTelemetry sull'host](/docs/telemetry/host-otel-collector).

:::cards
- [Collegare l'agente](#collegare-lagente): Installarlo, dargli la chiave segreta del monitor e avviarlo.
- [Cosa comunica l'agente](#cosa-comunica-lagente): CPU, memoria, dischi, carico, rete e processi.
- [Criteri di monitoraggio](#criteri-di-monitoraggio): Decidere quando il server conta come online od offline.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): L'agente non comunica, o il monitor non va mai offline.
:::

## Come funziona

L'agente viene eseguito come servizio di sistema. Ogni 30 secondi raccoglie un report e lo invia al vostro URL di OneUptime, firmato con la chiave segreta del monitor. OneUptime salva i valori come metriche del monitor e verifica il report rispetto ai criteri del monitor.

Il silenzio viene controllato a parte. Ogni minuto OneUptime rivaluta i criteri **Online** di ogni monitor Server / VM che non comunica da 3 minuti o più, e un server in silenzio più a lungo di quanto consentano i suoi criteri (3 minuti per impostazione predefinita) conta come offline. Un monitor senza criteri **Online** non viene mai segnato offline solo perché l'agente tace. Ciò che gli altri criteri hanno aperto resta aperto nel frattempo: un incidente per un disco pieno viene risolto da una comunicazione successiva, non dal silenzio. Per quel silenzio conta solo il tempo in cui OneUptime stava ricevendo: il tempo in cui OneUptime stesso si riavviava, veniva aggiornato o recuperava il ritardo non conta, come spiega [Quando OneUptime non riceve dati](/docs/monitor/when-oneuptime-is-not-receiving).

```mermaid title="Come un monitor Server / VM riceve i suoi dati"
flowchart TB
    agent["Agente di infrastruttura"] -->|"Report ogni 30 secondi"| oneuptime["OneUptime"]
    oneuptime --> criteria{"Criteri soddisfatti?"}
    sweep["Controllo ogni minuto"] -->|"Nessun report da 3 minuti"| criteria
    criteria -->|"Sì"| outcome["Cambio di stato, avviso o incidente"]
```

## Prima di iniziare

- Un monitor Server / VM nel vostro progetto.
- Il permesso di modificare i monitor. La chiave segreta, e i comandi di configurazione che la contengono, vengono mostrati solo a chi può modificare i monitor.
- Accesso root (Linux, macOS) o da amministratore (Windows) sul server. L'agente si installa come servizio di sistema.
- Linux (systemd, OpenRC o SysV init), FreeBSD (x86-64), macOS o Windows sul server, su x86-64 o ARM64 ([Sistemi supportati](#sistemi-supportati)).
- HTTPS in uscita dal server verso il vostro URL di OneUptime, direttamente o tramite un proxy HTTP.

## Collegare l'agente

I comandi qui sotto usano `https://oneuptime.com` e `YOUR_SECRET_KEY`. I comandi di configurazione del monitor contengono già il vostro URL di OneUptime e la chiave segreta del monitor, quindi copiateli dal monitor quando potete.

:::steps
### Aprire i comandi di configurazione del monitor

Andate in **Monitor**, aprite il monitor Server / VM e selezionate **Documentazione**. Le schede **Set up your Server Monitor (Linux/Mac)** e **Set up your Server Monitor (Windows)** contengono i comandi per questo monitor. Finché l'agente non comunica per la prima volta, li mostra anche la **Panoramica** del monitor.

### Installare l'agente

:::tabs
@tab Linux
Su Debian e Ubuntu, aggiungete il repository apt di OneUptime e installate l'agente da lì:

```bash
sudo install -m 0755 -d /etc/apt/keyrings
sudo curl -fsSL https://packages.oneuptime.com/gpg.key -o /etc/apt/keyrings/oneuptime.asc
sudo chmod a+r /etc/apt/keyrings/oneuptime.asc
echo "deb [signed-by=/etc/apt/keyrings/oneuptime.asc] https://packages.oneuptime.com/deb stable main" | sudo tee /etc/apt/sources.list.d/oneuptime.list
sudo apt-get update
sudo apt-get install oneuptime-infrastructure-agent
```

Su RHEL, Rocky Linux, AlmaLinux, Fedora e Amazon Linux, aggiungete il repository yum di OneUptime e installate l'agente da lì. Usate `yum` dove non c'è `dnf`, e accettate la chiave di firma di OneUptime quando vi viene chiesto.

```bash
sudo curl -fsSL https://packages.oneuptime.com/rpm/oneuptime.repo -o /etc/yum.repos.d/oneuptime.repo
sudo dnf install oneuptime-infrastructure-agent
```

Su qualsiasi altra distribuzione, usate lo script di installazione:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab macOS
Installate l'agente con Homebrew:

```bash
brew install oneuptime/tap/oneuptime-infrastructure-agent
```

Oppure usate lo script di installazione:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash
```
@tab Windows
Nel **Prompt dei comandi** aperto come amministratore, installate l'agente con winget:

```shell
winget install --id OneUptime.InfrastructureAgent --exact --scope machine
```

Poi riaprite il **Prompt dei comandi** come amministratore, perché `oneuptime-infrastructure-agent` sia nel percorso.

Senza winget, scaricate l'agente voi stessi:

1. Scaricate l'agente dall'[ultima release su GitHub](https://github.com/OneUptime/oneuptime/releases/latest): `oneuptime-infrastructure-agent_windows_amd64.zip` per x64, oppure `oneuptime-infrastructure-agent_windows_arm64.zip` per ARM64.
2. Estraete il file ZIP. Contiene `oneuptime-infrastructure-agent.exe`.
3. Aprite il **Prompt dei comandi** come amministratore nella cartella in cui l'avete estratto.

Per distribuire l'agente con Intune, Configuration Manager o Criteri di gruppo, usate `oneuptime-infrastructure-agent-amd64.msi` (o `oneuptime-infrastructure-agent-arm64.msi`) della stessa release. Installa l'agente in `C:\Program Files\OneUptimeInfrastructureAgent`, e un MSI più recente lo aggiorna sul posto e lo riavvia. Un MSI di una release precedente non può essere aggiornato: disinstallatelo prima una volta.
:::

Ogni metodo installa l'ultima release per il vostro sistema operativo e processore (x86-64 o ARM64). I repository apt e yum contengono i pacchetti `.deb` e `.rpm` allegati a ogni release di GitHub, firmati con la chiave pubblicata in `https://packages.oneuptime.com/gpg.key`, e i pacchetti mettono il binario in `/usr/bin`. Eseguito con `sudo`, lo script di installazione mette il binario `oneuptime-infrastructure-agent` in `/usr/local/bin` (in `$HOME/bin` senza `sudo`) e lo scarica con `curl` o `wget`. In un'installazione self-hosted, lo script viene servito dal vostro URL di OneUptime.

### Collegarlo al monitor

:::tabs
@tab Linux
```bash
sudo oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
@tab macOS
```bash
sudo oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
@tab Windows
```shell
oneuptime-infrastructure-agent configure --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```
:::

`configure` salva la chiave segreta e l'URL nel file di configurazione dell'agente e installa l'agente come servizio di sistema. Entrambi i flag sono obbligatori. In un'installazione self-hosted, sostituite `https://oneuptime.com` con il vostro URL.

Se il server raggiunge internet tramite un proxy, aggiungete `--proxy-url`:

```bash
sudo oneuptime-infrastructure-agent configure --proxy-url=http://proxy.example.com:8080 --secret-key=YOUR_SECRET_KEY --oneuptime-url=https://oneuptime.com
```

### Avviare l'agente

:::tabs
@tab Linux
```bash
sudo oneuptime-infrastructure-agent start
```
@tab macOS
```bash
sudo oneuptime-infrastructure-agent start
```
@tab Windows
```shell
oneuptime-infrastructure-agent start
```
:::

All'avvio, l'agente verifica la chiave segreta con OneUptime e invia subito il primo report. Finché non raggiunge OneUptime continua a riprovare: di nuovo dopo 5 secondi, poi ogni volta dopo il doppio del tempo, fino a circa una volta al minuto.

### Verificare che comunichi

Eseguite `sudo oneuptime-infrastructure-agent status` (senza `sudo` su Windows): stampa `Service is running`. In OneUptime, la **Panoramica** del monitor smette di mostrare i comandi di configurazione appena arriva il primo report, e la sua scheda **Metriche** inizia a mostrare i grafici del server.
:::

## Riferimento dell'agente

### Sistemi supportati

L'agente viene eseguito come servizio su Linux (systemd, OpenRC su Alpine/Gentoo/Artix, o SysV init), FreeBSD (`rc.d`), OpenBSD (`rc.d`/`rcctl` quando è compilato dai sorgenti), macOS (`launchd`) e Windows (servizio di Windows), su x86-64 e ARM64 (x86-64 per gli archivi precompilati di FreeBSD). Con ogni release vengono pubblicati anche pacchetti `.apk` per Alpine Linux, accanto a `.deb` e `.rpm`. Su qualsiasi altro sistema (come Termux/Android o un container senza un sistema di init), lo script di installazione si ferma prima di scaricare qualcosa, e `configure` prima di salvare qualcosa, ed entrambi dicono perché l'agente non può essere eseguito lì.

Vengono pubblicati archivi precompilati per Linux (x86-64 e ARM64, binari musl statici oltre a `.deb`, `.rpm` e `.apk`), FreeBSD (x86-64), macOS (x86-64 e ARM64) e Windows (x86-64 e ARM64). Gli host OpenBSD possono compilare `oneuptime-agent` dai sorgenti e gestirlo in modo nativo con `rcctl`, mentre gli host Termux/Android possono tenere l'agente della 18.7.0 (che non riceve più correzioni): vedete [Aggiornamento](/docs/installation/upgrading).

### Comandi

| Comando | Cosa fa |
| --- | --- |
| `configure --secret-key=<key> --oneuptime-url=<url>` | Salva le impostazioni e installa l'agente come servizio di sistema. Aggiungete `--proxy-url=<url>` per inviare i report tramite un proxy. |
| `start` | Avvia il servizio. Si rifiuta di partire finché non è stato eseguito `configure`. |
| `stop` | Ferma il servizio. |
| `restart` | Riavvia il servizio. |
| `status` | Indica se il servizio è in esecuzione o fermo. |
| `logs` | Stampa le ultime 100 righe del log dell'agente. `-n <lines>` stampa un altro numero di righe, e `-f` segue quelle nuove. |
| `uninstall` | Rimuove il servizio ed elimina il file di configurazione dell'agente. |
| `help` | Elenca i comandi. |

Eseguiteli con `sudo` su Linux e macOS, e da un **Prompt dei comandi** da amministratore su Windows. Per cambiare la chiave segreta, l'URL o il proxy di un agente già configurato, eseguite `stop` e `uninstall`, poi di nuovo `configure` e `start`. Ogni comando stampa cosa ha fatto, o perché non è riuscito, e scrive lo stesso nel log dell'agente. Se il servizio si ferma per un errore, il gestore dei servizi lo riavvia, su Linux e Windows dopo due minuti. Un servizio Windows creato dal `configure` di un agente precedente si riavvia solo dopo aver eseguito di nuovo `uninstall` e `configure`.

### File

| File | Linux e macOS | Windows |
| --- | --- | --- |
| Configurazione | `/etc/oneuptime-infrastructure-agent/config.json` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\config.json` |
| Log | `/var/log/oneuptime-infrastructure-agent/oneuptime-infrastructure-agent.log` | `%PROGRAMDATA%\oneuptime-infrastructure-agent\oneuptime-infrastructure-agent.log` |

Quando l'agente non può scrivere in queste directory, usa invece `~/.oneuptime-infrastructure-agent/`. Le variabili d'ambiente `ONEUPTIME_AGENT_CONFIG_PATH` e `ONEUPTIME_AGENT_LOG_PATH` impostano esplicitamente l'uno o l'altro percorso.

### Aggiornamenti e rimozione

Aggiornate l'agente nello stesso modo in cui l'avete installato:

| Installato con | Aggiornamento |
| --- | --- |
| apt | `sudo apt-get update && sudo apt-get install --only-upgrade oneuptime-infrastructure-agent` |
| dnf o yum | `sudo dnf upgrade oneuptime-infrastructure-agent` |
| Homebrew | `brew upgrade oneuptime-infrastructure-agent` |
| winget | `winget upgrade --id OneUptime.InfrastructureAgent --exact` |
| MSI | Installate l'MSI più recente. |
| Script di installazione | Eseguite di nuovo lo script di installazione. |

Un aggiornamento non riavvia l'agente in esecuzione, quindi eseguite `restart` subito dopo. Su Windows, eseguite `stop` prima di `winget upgrade` e `start` dopo: winget non può sostituire il programma mentre il servizio lo sta eseguendo.

Per rimuovere l'agente, eseguite prima `uninstall`, poi rimuovete il pacchetto con lo strumento con cui l'avete installato, per esempio `sudo apt-get remove oneuptime-infrastructure-agent`.

## Cosa comunica l'agente

Ogni report contiene il nome host del server e:

| Ambito | Cosa viene comunicato |
| --- | --- |
| CPU | Utilizzo in %, numero di core, utilizzo per core, e tempo trascorso in user, system, idle, attesa I/O, steal, nice, IRQ e soft IRQ dal report precedente |
| Memoria | Memoria totale, usata, libera e disponibile, buffer e cache, utilizzo in %, e swap totale, usato, libero e utilizzo in % |
| Dischi | Per ogni disco montato, tranne le immagini in sola lettura (snap, ISO) e `/dev`: percorso di montaggio, dispositivo, file system, spazio totale, usato e libero, utilizzo in % come lo calcola `df`, byte e operazioni letti e scritti, e tempo di I/O |
| Carico | Medie di carico a 1, 5 e 15 minuti |
| Rete | Per ogni interfaccia: byte e pacchetti inviati e ricevuti, errori e scarti in ingresso e in uscita; più le connessioni stabilite e in ascolto |
| Host | Sistema operativo, piattaforma e versione, versione e architettura del kernel, uptime, ora di avvio, virtualizzazione e numero di processi |
| Processi | Fino a 100 processi, quelli che usano più CPU e poi più memoria, e qualsiasi altro processo indicato dai filtri sui processi del monitor: nome, PID, comando, CPU in %, memoria, stato, thread, utente e ora di avvio; un processo di cui non si può leggere la riga di comando, come un processo Windows protetto, senza il suo comando |

I valori che il sistema operativo non fornisce vengono omessi, e un criterio su un valore che il report non contiene non è soddisfatto: un valore mancante non vale 0. La scheda **Metriche** del monitor mostra i grafici di disponibilità, CPU, memoria, utilizzo e I/O dei dischi, medie di carico, swap, traffico ed errori di rete, connessioni, uptime e numero di processi.

Su macOS i volumi di un disco condividono il suo spazio libero, quindi l'utilizzo di ciascuno, come `/`, è quello dell'intero disco. Lì `df` conta come usati solo i file di quel singolo volume.

## Criteri di monitoraggio

I criteri decidono quando il monitor è online, degradato od offline, e quando apre un avviso o un incidente. Ogni filtro di un criterio ha un **Tipo di filtro**, una **Condizione del filtro** e, per la maggior parte dei tipi, un valore.

| Tipo di filtro | Cosa controlla | Condizioni del filtro |
| --- | --- | --- |
| Online | Se l'agente ha comunicato di recente (negli ultimi 3 minuti, per impostazione predefinita) | Vero, Falso |
| Utilizzo CPU (in %) | Utilizzo complessivo della CPU | Maggiore di, Minore di, Maggiore o uguale a, Minore o uguale a |
| Utilizzo della memoria (in %) | Memoria in uso | Come per la CPU |
| Utilizzo del disco (in %) | Utilizzo del disco indicato in **Percorso del disco** | Come per la CPU |
| Utilizzo dello swap (in %) | Swap in uso | Come per la CPU |
| Attesa I/O della CPU (in %) | Quota del tempo di CPU passata ad attendere l'I/O | Come per la CPU |
| Carico medio (1 minuto) | Media di carico dell'ultimo minuto | Come per la CPU |
| Carico medio (5 minuti) | Media di carico degli ultimi 5 minuti | Come per la CPU |
| Carico medio (15 minuti) | Media di carico degli ultimi 15 minuti | Come per la CPU |
| Nome del processo del server | Se è in esecuzione un processo con questo nome (senza distinzione tra maiuscole e minuscole) | È in esecuzione, Non è in esecuzione |
| Comando del processo del server | Se è in esecuzione un processo con esattamente questa riga di comando (senza distinzione tra maiuscole e minuscole) | È in esecuzione, Non è in esecuzione |
| PID del processo del server | Se è in esecuzione un processo con questo PID | È in esecuzione, Non è in esecuzione |

**Percorso del disco** accetta un punto di montaggio o un dispositivo, come `/`, `/mnt/data`, `C:\` o `/dev/sda1`; se lasciato vuoto vale `/`. Inserite `*` per controllare ogni disco comunicato dall'agente: ogni disco che supera la soglia riceve un avviso proprio, così un secondo disco che si riempie non resta nascosto dietro l'avviso aperto del primo. Maiuscole e minuscole e un `/` o `\` finale non contano, e un dispositivo indica il disco montato da esso. Un percorso che non indica nessun disco comunicato dall'agente non corrisponde. Quando l'agente non riesce a leggere i processi del server, il suo report non ha un elenco dei processi e nessun filtro sui processi corrisponde, che controlli che un processo sia in esecuzione o che non lo sia.

Un filtro sui processi controlla ogni processo del server, non solo i 100 elencati in un report. All'avvio, e poi ogni 5 minuti, l'agente chiede a OneUptime i nomi, le righe di comando e i PID indicati dai filtri sui processi del monitor, e ogni report aggiunge un processo per ciascuno di essi che trova tra gli altri. Un filtro aggiunto o modificato dall'ultima richiesta dell'agente controlla solo i processi elencati nel report fino alla richiesta successiva: un processo tra questi è in esecuzione, e di un processo al di fuori non si sa se sia in esecuzione o no, quindi nessuna delle due condizioni è soddisfatta. Un agente della versione 18.3.0 o precedente non chiede, e un processo al di fuori dei 100 che elenca conta come non in esecuzione: aggiornatelo perché venga controllato ogni processo.

### Valutare su un periodo di tempo

**Valuta questo criterio su un periodo di tempo** è una casella di controllo a parte nel modulo dei criteri, non una condizione del filtro. È disponibile per **Online** e per ogni tipo di filtro numerico. Attivatela per confrontare un aggregato – scelto in **Valuta** (Media, Somma, Valore massimo, Valore minimo, Percentile, Tutti i valori, Qualsiasi valore, Conteggio, Percentuale, Cambi di stato, Controllo precedente) sulla finestra impostata da **Nell'ultimo periodo di** – invece del valore dell'ultimo controllo. Su un filtro **Online**, la finestra è il tempo per cui l'agente può restare in silenzio prima che il server conti come offline.

L'opzione **Tutti i valori** corrisponde solo quando la finestra è davvero coperta da dati. Un monitor appena creato, o uno i cui controlli hanno smesso di essere registrati, non ha abbastanza storico per dire qualcosa sugli ultimi N minuti, quindi il criterio attende invece di corrispondere sull'unica lettura che ha. **Qualsiasi valore** è l'impostazione per «avvisami appena un singolo controllo supera la soglia» e scatta comunque subito.

**Se nessun dato** controlla cosa succede finché la finestra non può sostenere il criterio:

| Se nessun dato | Comportamento | Usatelo per |
| --- | --- | --- |
| **Ignore** (predefinito) | Il criterio non corrisponde. | Avvisi a soglia ordinari. |
| **Trigger** | I dati mancanti vengono trattati come il problema. | Controlli di tipo heartbeat, in cui il silenzio è di per sé un guasto. |
| **Treat As Zero** | La finestra viene confrontata come un singolo zero. | Contatori, in cui «nessun evento» significa davvero zero. |

> [!TIP]
> CPU e carico hanno continuamente brevi picchi. Valutateli su qualche minuto con **Media** o **Tutti i valori** invece di avvisare su un singolo report.

### Esempi di criteri

| Obiettivo | Tipo di filtro | Condizione del filtro | Valore |
| --- | --- | --- | --- |
| Segnare il server offline quando l'agente smette di comunicare | Online | Falso | — |
| Avvisare quando l'utilizzo della CPU supera il 90% | Utilizzo CPU (in %) | Maggiore di | `90` |
| Avvisare quando il disco root è pieno oltre l'85% | Utilizzo del disco (in %), **Percorso del disco** `/` | Maggiore di | `85` |
| Avvisare per ogni disco pieno oltre l'85%, un avviso per disco | Utilizzo del disco (in %), **Percorso del disco** `*` | Maggiore di | `85` |
| Avvisare quando l'utilizzo della memoria supera l'80% | Utilizzo della memoria (in %) | Maggiore di | `80` |
| Avvisare quando nginx smette di essere in esecuzione | Nome del processo del server | Non è in esecuzione | `nginx` |

## Risoluzione dei problemi

:::details L'agente non comunica
- Verificate che il servizio sia in esecuzione: `sudo oneuptime-infrastructure-agent status`.
- Leggete il suo log: `sudo oneuptime-infrastructure-agent logs -n 50`. Una riga `Metrics successfully pushed to OneUptime server` significa che OneUptime ha verificato la chiave segreta e ha accettato un report. La scheda **Metriche** del monitor mostra i grafici del server non appena OneUptime lo ha elaborato.
- L'agente verifica la chiave segreta all'avvio e si chiude se OneUptime la rifiuta, registrando `Secret key is invalid`. Confrontate la chiave con quella nella pagina **Impostazioni** del monitor, in **Reimposta la chiave segreta del monitor del server**. Finché OneUptime non è raggiungibile, l'agente registra `The secret key could not be verified with OneUptime yet` e riprova.
- Assicuratevi che il server possa raggiungere il vostro URL di OneUptime via HTTPS e che nessun firewall blocchi le connessioni in uscita.
:::

:::details `sudo` dice che il comando non è stato trovato
I pacchetti mettono l'agente in `/usr/bin`, che è in ogni percorso. Eseguito con `sudo`, lo script di installazione lo mette in `/usr/local/bin`, che alcuni sistemi, come RHEL, escludono dal percorso di sudo: lì lo script stampa i comandi con il percorso completo dell'agente, `sudo /usr/local/bin/oneuptime-infrastructure-agent configure ...`. Prima lo script metteva l'agente in `$HOME/bin`, cioè `/root/bin` con `sudo`: eseguite un agente installato allora con quel percorso completo, oppure installatelo di nuovo. Per installare invece l'agente in una directory del percorso di sistema, passate `-b` allo script:

```bash
curl -sSL https://oneuptime.com/docs/static/scripts/infrastructure-agent/install.sh | sudo bash -s -- -b /usr/bin
```
:::

:::details `start` dice che la configurazione del servizio non è stata trovata
`configure` non è stato eseguito, oppure `uninstall` ne ha rimosso la configurazione. Eseguite `configure` con la chiave segreta e l'URL, poi `start`.
:::

:::details Il monitor non va mai offline quando il server è giù
Solo un criterio **Online** segna offline un server silenzioso. Aggiungetene uno con la **Condizione del filtro** impostata su **Falso**, e impostate lo stato del monitor che applica.
:::

:::details I report non passano attraverso il proxy
- Verificate l'URL e la porta del proxy passati a `--proxy-url`.
- Assicuratevi che il proxy consenta le connessioni verso il vostro URL di OneUptime.
- Per cambiare proxy, eseguite `stop` e `uninstall`, poi `configure` con il nuovo `--proxy-url`, e `start`.
:::

## Passaggi successivi

:::cards
- [Monitor host](/docs/monitor/host-monitor): Il monitor da usare per i nuovi server, basato sulle metriche host di OpenTelemetry.
- [Collector OpenTelemetry sull'host](/docs/telemetry/host-otel-collector): Inviare metriche e log dell'host da Linux, macOS e Windows.
- [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating): Mettere i dettagli di CPU, memoria, disco e processi nei titoli degli incidenti.
:::

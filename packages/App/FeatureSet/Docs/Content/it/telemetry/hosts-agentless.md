# Host senza agent

Monitora server Linux, FreeBSD, OpenBSD e Windows, host e appliance con supporto SNMP e BMC bare-metal senza installare alcun software sulla macchina di destinazione. Una sonda OneUptime interroga ogni host tramite comandi di sola lettura e converte i dati raccolti nelle stesse metriche OpenTelemetry inviate dall'[OpenTelemetry Collector](/docs/telemetry/hosts), così ogni pagina **Host**, ogni regola sullo stato di integrità e ogni modello di [Monitor degli host](/docs/monitor/host-monitor) funzionano allo stesso modo.

:::cards
- [Collector o sonda?](#collector-o-sonda): Confronta il polling senza agent con l'OpenTelemetry Collector.
- [Prima di iniziare](#prima-di-iniziare): Configura una sonda personalizzata e credenziali di sola lettura con privilegi minimi.
- [Aggiungere un host senza agent](#aggiungere-un-host-senza-agent): Crea un profilo credenziali, testa la connessione e considera attendibile l'impronta digitale.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Risolvi errori di impronta digitale, autenticazione, permessi e raggiungibilità.
:::

## Come funziona

```mermaid
flowchart TB
    OU["OneUptime"] -->|"interroga gli host<br/>ogni 10 secondi"| P["La tua sonda"]
    P -->|"SSH, WinRM,<br/>SNMP o Redfish"| H["Host Linux, Windows,<br/>SNMP o BMC"]
    P -->|"Metriche OTLP<br/>su HTTPS"| OU
    OU --> V["Pagine host, integrità<br/>e Monitor degli host"]
```

Ogni 10 secondi la tua sonda chiede a OneUptime quali host devono essere interrogati e quali test di connessione sono in attesa. Per ogni host in scadenza, la sonda si connette tramite il protocollo configurato utilizzando query di sola lettura, traduce le letture nelle metriche OpenTelemetry standard `system.*`, `process.*`, `systemd.unit.state`, `windows.service.status` e `hw.*` e le carica su OneUptime. Tutte le viste Host esistenti, i controlli di integrità e i modelli di avviso valutano queste metriche esattamente come per un host gestito da collector.

## Collector o sonda?

| | OpenTelemetry Collector | Sonda (questa pagina) |
| --- | --- | --- |
| Software sull'host | `otelcol-contrib` e `opampsupervisor` | Nessuno |
| CPU, memoria, disco, rete, processi, servizi | Inclusi | Ciò che [legge il protocollo](#cosa-legge-ogni-protocollo) |
| Hardware bare-metal (alimentatori, ventole, temperatura, RAID) | Non incluso | Incluso (Redfish BMC) |
| Log di sistema, log eventi di Windows, profili continui | Inclusi | Non inclusi (passa al Collector in qualsiasi momento) |
| Direzione di rete | HTTPS in uscita da ogni host | In ingresso dalla tua sonda verso ogni host |
| Report massimo per raccolta | Nessun limite | 16 MiB |
| Caso d'uso ideale | Host di produzione che richiedono log e telemetria approfondita | Host blindati, flotte Windows, appliance legacy, BMC bare-metal |

Puoi spostare qualsiasi host tra **Senza agent (Sonda)** e **OpenTelemetry Collector** in qualsiasi momento nella pagina **Impostazioni** dell'host, mantenendo cronologia, monitor, etichette e proprietari.

### Cosa legge ogni protocollo

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU, memoria, swap, tempo di attività | Sì | Sì | Sì | Sì |
| Carico medio | Sì | Sì | No | Con `UCD-SNMP-MIB` |
| Spazio dei file system | Sì | Sì | Sì | Sì |
| Inode dei file system | Sì | Sì | No | No |
| Traffico di rete | Sì | Sì | Sì | Sì |
| Letture e scritture su disco | Sì | Sì | Sì | No |
| Numero di processi | Per stato | Per stato | In totale | In totale |
| Processi principali, una volta attivati | Sì | Sì | Sì | No |
| Servizi | Unità systemd | No | Servizi Windows | No |

Redfish legge l'hardware di un server e nulla del suo sistema operativo. Con SSH e WinRM, ciò che un host non ha dato è elencato con il motivo nel risultato del test di connessione e nella pagina **Impostazioni** dell'host.

## Prima di iniziare

- **Una sonda in grado di raggiungere i tuoi host.** Usa una [sonda personalizzata](/docs/probe/custom-probe) distribuita nella tua rete privata. Su OneUptime Cloud le sonde condivise non ricevono mai credenziali degli host. Su un'installazione self-hosted, anche le sonde della tua istanza possono effettuare la raccolta.
- **Credenziali di sola lettura per ciascun protocollo che intendi utilizzare.** Crea un account dedicato con privilegi minimi invece di usare `root` o un amministratore di dominio:

:::tabs
@tab Linux / BSD (SSH)
Crea un utente dedicato di sola lettura senza `sudo`, aggiungi la parte pubblica di una coppia di chiavi Ed25519 al suo file `authorized_keys` e annota l'impronta digitale SSH dell'host per poterla verificare alla prima connessione:

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

Su FreeBSD e OpenBSD crea l'utente come root con i comandi del sistema:

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

Sulla porta TCP `22` la sonda esegue solo comandi di lettura, e mai `sudo`:

- **Linux:** `uname`, `hostname`, `nproc`, `df`, `ps`, `systemctl`, `cat` e `head`. Legge file in `/proc` e `/etc/os-release`.
- **FreeBSD:** `uname`, `sysctl`, `df`, `swapinfo`, `netstat`, `iostat`, `ifconfig`, `ps`, `date`, `id` e `cat`.
- **OpenBSD:** `uname`, `sysctl`, `vmstat`, `systat`, `df`, `mount`, `swapctl`, `netstat`, `ifconfig`, `ps`, `date` e `cat`.

@tab Windows (WinRM)
Abilita WinRM su HTTPS sulla porta TCP `5986` e crea un account locale o Active Directory dedicato. Per CPU, memoria, dischi, rete e processi non servono diritti di amministratore:

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

Concedi all'account i permessi **Enable Account** e **Remote Enable** sullo spazio dei nomi WMI `root\cimv2` tramite `wmimgmt.msc` (o tramite Criteri di gruppo in un dominio). Su un controller di dominio i due gruppi sono gruppi del dominio: aggiungi l'account con `Add-ADGroupMember`. Preferisci **WinRM NTLM** (NTLMv2 su HTTPS `5986`) rispetto a **WinRM Basic**.

I servizi Windows richiedono di più. Dalla rete, Windows li elenca solo a un amministratore del server, oppure a un account che ha ricevuto [il diritto di elencarli e interrogarli](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights). La scelta migliore è un account di dominio: dalla rete, Windows trattiene i diritti di un amministratore locale finché `LocalAccountTokenFilterPolicy` non è impostato. Per fare a meno dei servizi, disattiva **Raccogli stati dei servizi** in **Altri campi**, o più tardi nella pagina **Impostazioni** dell'host.

@tab SNMP
Configura `snmpd` sulla porta UDP `161` con un utente SNMPv3 `authPriv` di sola lettura (autenticazione SHA-256 o SHA-512 e cifratura AES-128 o AES-256). Usa le community string SNMPv2c solo su reti legacy isolate:

```conf title="snmpd.conf"
rouser oneuptime priv
```

La sonda legge gli OID standard `SNMPv2-MIB`, `HOST-RESOURCES-MIB`, `UCD-SNMP-MIB` e `IF-MIB`.

@tab BMC bare-metal (Redfish)
Crea un utente **ReadOnly** nell'interfaccia web del BMC del tuo server (Dell iDRAC, HPE iLO, Supermicro BMC o Lenovo XCC) raggiungibile sulla porta TCP `443`.

La sonda chiama solo endpoint HTTP `GET` sotto `/redfish/v1/` ed emette le metriche `hw.host.power_state`, `hw.host.health`, `hw.power`, `hw.power_supply.status`, `hw.temperature`, `hw.temperature.status`, `hw.fan.speed`, `hw.fan.status` e `hw.disk.status`, compatibili con i modelli di avviso bare-metal di OneUptime.
:::

## Aggiungere un host senza agent

:::steps
### Crea un profilo credenziali

Apri **Prodotti → Infrastruttura → Host → Configurazione → Profili credenziali** e crea un profilo per il protocollo e il metodo di autenticazione scelti. Salva un profilo una volta sola e riutilizzalo su tutti gli host di cui hai bisogno.

### Apri Aggiungi host

Apri **Prodotti → Infrastruttura → Host**, fai clic su **Aggiungi host** e seleziona **Monitora senza agent**.

### Scegli protocollo, sonda e profilo

Scegli **Linux / BSD (SSH)**, **Windows (WinRM / WMI)**, **SNMP** o **BMC bare-metal (Redfish)**. Inserisci l'indirizzo IP o il nome host, scegli la tua sonda personalizzata e seleziona il profilo credenziali. Apri **Altri campi** per modificare la porta, le impostazioni TLS o l'intervallo di raccolta (da 1 a 60 minuti), e che cosa viene raccolto: **Raccogli stati dei servizi** è attivo, e **Raccogli processi principali** è disattivato finché non lo attivi.

### Testa la connessione e considera attendibile l'impronta digitale

Fai clic su **Testa connessione**. La sonda si connette all'host, verifica l'autenticazione e segnala il sistema operativo rilevato, i core della CPU, la memoria e i file system. Segnala anche che cosa non ha potuto leggere e perché, ad esempio i servizi su un host senza systemd, o su Windows senza il diritto di leggerli.

Per gli host SSH e i certificati autofirmati di WinRM HTTPS o Redfish, il primo test si ferma prima di inviare le credenziali (oppure non supera la convalida del certificato) e mostra l'impronta digitale SHA-256 dell'host. Verifica l'impronta digitale sull'host e fai clic su **Considera attendibile questa impronta e riprova il test**.

### Salva e avvia il monitoraggio

Fai clic su **Salva e avvia monitoraggio**. L'host si apre con la scheda di stato **Raccolta dati senza agent (Sonda)** che mostra **In raccolta** non appena il primo polling riesce.
:::

## Aggiungere molti host contemporaneamente

### Importazione in blocco (CSV o elenco)

Apri **Aggiungi host → Monitora senza agent** e passa a **Importazione in blocco (CSV / elenco)** per aggiungere fino a 250 host in un unico batch usando protocollo, sonda e profilo credenziali condivisi. Incolla un host per riga oppure un CSV con colonne facoltative:

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### Infrastructure as Code (Terraform)

Sia `HostCredentialProfile` sia `Host` sono esposti tramite l'API di OneUptime e il provider Terraform, con tutti gli attributi segreti contrassegnati come di sola scrittura e sensibili:

```hcl title="agentless-hosts.tf"
resource "oneuptime_host_credential_profile" "linux_ssh" {
  name            = "Linux Prod SSH"
  protocol        = "SSH"
  auth_method     = "SshKey"
  username        = "oneuptime"
  ssh_private_key = var.oneuptime_ssh_private_key
}

resource "oneuptime_host" "web_prod_01" {
  name                           = "web-prod-01"
  host_identifier                = "web-prod-01"
  collection_method              = "Probe"
  collection_protocol            = "SSH"
  collection_address             = "10.0.1.10"
  collection_port                = 22
  collection_probe_id            = var.custom_probe_id
  host_credential_profile_id     = oneuptime_host_credential_profile.linux_ssh.id
  collection_interval_in_minutes = 1

  # Top processes are off by default. maxProcesses is how many to read, 25 if left out.
  collection_options = jsonencode({ collectProcesses = true, maxProcesses = 50 })
}
```

## Sicurezza e blocco dell'impronta digitale

- **Credenziali cifrate di sola scrittura.** Password, chiavi private SSH, passphrase SSH, community string SNMP e chiavi SNMPv3 sono cifrate a riposo e non vengono mai restituite dall'API o dalla dashboard. Vengono decifrate in memoria solo quando vengono inviate tramite HTTPS alla sonda assegnata.
- **Blocco rigoroso dell'identità.** Le chiavi host SSH e i certificati TLS (WinRM HTTPS e Redfish) non vengono mai accettati ciecamente. Fissa un'impronta digitale SHA-256 una volta; se la chiave o il certificato dell'host cambiano in seguito, la raccolta si mette subito in pausa con `HostKeyChanged` o `CertificateChanged` finché non esamini la nuova impronta digitale e fai clic su **Considera attendibile la nuova impronta e riprova**.
- **Protezione automatica dal blocco degli account.** In caso di `AuthenticationFailed`, OneUptime mette subito in pausa il polling pianificato invece di riprovare con credenziali errate, evitando il blocco degli account Active Directory e i ban di `fail2ban`. Correggi il profilo credenziali e fai clic su **Riprova**.

## Passare tra una sonda e il collector

Apri la pagina **Impostazioni** di qualsiasi host:

- Su un host senza agent, fai clic su **Passa al Collector**, poi esegui sulla macchina il comando della pagina **Collector** dell'host. Installa l'[OpenTelemetry Collector](/docs/telemetry/hosts) per log, log eventi di Windows o profilazione continua e dice quale host è la macchina (`--host-name`): l'host mantiene cronologia, monitor, etichette e proprietari, comunque si chiami la macchina.
- Su un host con collector, fai clic su **Passa a Senza agent (Sonda)**, scegli protocollo, sonda e profilo credenziali, e arresta il collector non appena il primo polling della sonda riesce.

## Riferimento

| Impostazione | Valore predefinito | Limite o note |
| --- | --- | --- |
| Raccogli ogni | 1 minuto | Minuti interi da 1 a 60. Un host letto meno spesso di ogni 5 minuti passa a **Non segnala** solo quando mancano due letture di seguito, non dopo 15 minuti, e il suo monitor [Host Stopped Reporting](/docs/monitor/host-monitor) aspetta altrettanto. |
| Raccolte simultanee per sonda | 16 | Le raccolte più lente non si accumulano mai |
| Report massimo per raccolta | 16 MiB | Usa l'OpenTelemetry Collector per host più grandi |
| Timeout del test di connessione | 90 secondi per l'avvio, 120 secondi per l'esecuzione | Fino a 10 test attivi per progetto |
| Processi principali raccolti | Nessuno finché non attivi **Raccogli processi principali**, poi 25 | Da 1 a 100, con `maxProcesses` nelle `collectionOptions` dell'host, tramite l'API o Terraform |
| Importazione CSV in blocco | 1 batch | Fino a 250 host per importazione |

## Risoluzione dei problemi

:::details La chiave host o il certificato TLS non è attendibile o è cambiato
Quando l'host presenta una chiave SSH non fissata (`HostKeyUntrusted`) o un certificato TLS autofirmato (`CertificateUntrusted`), verifica la sua impronta digitale SHA-256 sulla macchina di destinazione e considerala attendibile in OneUptime. Se la chiave o il certificato sono stati ruotati (`HostKeyChanged` o `CertificateChanged`), conferma che la rotazione sia intenzionale, quindi fai clic su **Considera attendibile la nuova impronta e riprova** nella pagina **Impostazioni** dell'host.
:::

:::details Autenticazione non riuscita e raccolta in pausa
OneUptime mette automaticamente in pausa il polling in caso di `AuthenticationFailed` per proteggere da blocchi degli account Active Directory e ban di `fail2ban`. Controlla nome utente, dominio, chiave o chiavi SNMPv3 in **Host → Configurazione → Profili credenziali**, poi fai clic su **Riprova** nella pagina **Impostazioni** dell'host.
:::

:::details Permesso negato nella lettura di metriche o servizi
Verifica che l'utente Linux possa leggere `/proc` ed eseguire `systemctl list-units`, che l'account Windows appartenga ai gruppi `Remote Management Users` e `Performance Monitor Users` con accesso di sola lettura a `root\cimv2`, oppure che l'utente Redfish abbia il ruolo **ReadOnly**. Se viene rifiutata solo una parte, come i servizi Windows, il resto viene raccolto e la pagina **Impostazioni** dell'host elenca che cosa manca e perché.
:::

:::details Host non raggiungibile o connessione scaduta
Verifica che la tua sonda personalizzata possa raggiungere l'host di destinazione sulle porte TCP `22` (SSH), TCP `5986` (WinRM HTTPS), UDP `161` (SNMP) o TCP `443` (Redfish), e che i firewall dell'host consentano il traffico dall'indirizzo IP della sonda.
:::

:::details La sonda non ha preso in carico il test di connessione
Controlla che la sonda personalizzata selezionata sia connessa e aggiornata a una release di OneUptime che supporta la raccolta host senza agent. Un test scade dopo 90 secondi se nessuna sonda lo prende in carico.
:::

:::details Un host compare due volte nell'elenco dopo il passaggio al collector
Il collector è stato installato con un comando che non dice quale host è la macchina, come quello di **Aggiungi host**, e la macchina si chiama diversamente dall'host in OneUptime: per esempio `web-prod-01` e non `web-prod-01.example.com`. Esegui sulla macchina il comando della pagina **Collector** del primo host, poi elimina il secondo. Per un collector configurato a mano, imposta invece `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` nel suo ambiente, dove `NAME` è il **Nome host (host.name)** nella pagina **Impostazioni** del primo host.
:::

## Passi successivi

:::cards
- [Host](/docs/telemetry/hosts): Installa l'OpenTelemetry Collector gestito con un solo comando.
- [OpenTelemetry Collector per host](/docs/telemetry/host-otel-collector): Configura `otelcol-contrib` manualmente per log e scraper personalizzati.
- [Monitor degli host](/docs/monitor/host-monitor): Ricevi avvisi su CPU, memoria, disco, servizi e hardware BMC bare-metal.
- [Sonde personalizzate](/docs/probe/custom-probe): Distribuisci una sonda personalizzata all'interno della tua rete privata.
:::

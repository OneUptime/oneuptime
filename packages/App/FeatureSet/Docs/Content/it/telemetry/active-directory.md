# Active Directory

Scopri quando un controller di dominio o uno dei suoi servizi si ferma, quando i controller di dominio non si copiano più la directory e quando qualcuno prova a prendere il controllo del dominio. I tuoi controller di dominio eseguono lo stesso collector degli altri tuoi host Windows. La configurazione predefinita di OneUptime legge ciò che ha solo un controller di dominio, quindi non c'è nessuna configurazione da scrivere.

:::cards
- [Che cosa ti dice OneUptime](#che-cosa-ti-dice-oneuptime): Ogni guasto di un dominio e l'avviso, il monitor o la regola che te lo dice.
- [Configurarlo](#configurarlo): Sei passaggi, prima il collector.
- [Controllare dalla rete](#controllare-dalla-rete): La porta, il certificato, i record DNS e l'orologio della directory.
- [Provarlo](#provarlo): Tre piccole prove che mostrano che funziona nel tuo dominio.
:::

## Che cosa ti dice OneUptime

| Che cosa va storto | Che cosa te lo dice |
| --- | --- |
| Un controller di dominio cade o il suo disco si riempie | Gli avvisi **Host Stopped Reporting** e **High Filesystem Usage** |
| Uno dei suoi servizi si ferma, come Active Directory Domain Services, Kerberos, DNS o Netlogon | L'avviso **Windows Service Stopped** |
| I controller di dominio non si copiano più la directory o i suoi criteri di gruppo | [Un avviso sugli errori che registrano](#avvisa-quando-la-replica-non-riesce) |
| La directory non accetta connessioni, il suo certificato scade, i suoi record DNS sono spariti o il suo orologio è sfasato | [Monitor che controllano dalla rete](#controllare-dalla-rete) |
| Qualcuno indovina password, ne copia gli hash o cambia un gruppo di amministratori, un criterio di gruppo o una relazione di trust | [Regole di sicurezza](#attiva-le-regole-di-sicurezza) |

> [!NOTE]
> OneUptime legge gli eventi e i contatori di un controller di dominio come li documenta Microsoft. [Provalo](#provarlo) nel tuo dominio prima di farci affidamento.

## Prima di iniziare

- Controller di dominio con Windows Server 2019 o successivo, diritti di amministratore su ciascuno e HTTPS in uscita da essi verso il tuo URL di OneUptime.
- Il diritto di modificare il criterio di gruppo dei tuoi controller di dominio, se uno stabilisce [che cosa registra Windows](#stabilisci-che-cosa-registra-windows).
- Una [sonda personalizzata](/docs/probe/custom-probe) nella stessa rete, per i [controlli dalla rete](#controllare-dalla-rete).

## Configurarlo

:::steps
### Aggiungi i tuoi controller di dominio

Apri **Prodotti → Infrastruttura → Host**, seleziona **Aggiungi host** e scegli **Windows**. Esegui il comando mostrato su ogni controller di dominio, in PowerShell come amministratore. [Aggiungere un host](/docs/telemetry/hosts#aggiungere-un-host) ne spiega le opzioni.

Ogni controller di dominio compare in **Host**. Oltre a ciò che invia ogni host Windows, invia gli errori e gli avvisi dei suoi log eventi Directory Service, DFS Replication e DNS Server e cinque numeri della directory: le sessioni LDAP, i bind e le ricerche al secondo, la durata dell'ultimo bind riuscito e le operazioni di replica in attesa.

### Apri la dashboard

Apri **Prodotti → Dashboard**, fai clic su **Crea dashboard** e scegli **Active Directory Dashboard**. Mostra i tuoi controller di dominio uno accanto all'altro: questi numeri, se i servizi della directory sono in esecuzione, gli errori che registrano e chi ha cambiato account, gruppi e criteri.

### Attiva gli avvisi

Apri uno dei controller di dominio in **Host** e poi le sue **Raccomandazioni**. Scegli **Intera flotta (Tutti gli host)**, seleziona **Host Stopped Reporting**, **High Filesystem Usage** e **Windows Service Stopped** e creali. Ciascuno è un solo monitor per tutti i tuoi host, compresi quelli che aggiungerai in seguito.

**Windows Service Stopped** sorveglia i servizi che si avviano con Windows. Per vedere quali servizi della directory lo fanno, esegui questo su un controller di dominio:

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### Avvisa quando la replica non riesce

Un controller di dominio che non riesce a copiare dagli altri lo scrive nei suoi log eventi, con uno di questi eventi:

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

Fatti avvisare con un [monitor dei log](/docs/monitor/logs-monitor):

1. Vai in **Monitor** e fai clic su **Crea monitor**. Fai clic su **Altri tipi di monitor**, scegli **Log** e inserisci un nome.
2. Scegli **Compare un messaggio** e lascia vuoto **Il messaggio contiene**.
3. Apri **Altri campi**. In **Filtra per attributi** aggiungi l'attributo `winlog.event_id`, scegli **corrisponde a** e incolla la riga qui sopra. Aggiungi allo stesso modo `winlog.channel`, con `Directory Service OR DFS Replication`: il server DNS ha un `4012` tutto suo. In **Raggruppa per attributi** aggiungi `resource.host.name`.
4. In **Quando avvisare** lascia **Più di** `0` e imposta **Finestra temporale** su **Ultime 24 ore**.
5. In **Cosa succede** lascia **Crea un avviso** e dai all'avviso il titolo `Active Directory replication fails on {{resource.host.name}}`.

Ogni controller di dominio ha un avviso tutto suo, che si risolve quando per un giorno non ha registrato nessuno di questi eventi. Il testo dell'evento dice che cosa non è riuscito, e Microsoft spiega [come trovarne la causa](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems). `2213` e `4012` sono di DFS Replication, che copia i criteri di gruppo.

### Attiva le regole di sicurezza

In **Prodotti → Eventi di sicurezza → Panoramica** fai clic su **Attiva quanto consigliato**. OneUptime trova allora gli eventi di sicurezza nei log dei tuoi host e ti dice quando qualcuno indovina password. Per il resto apri **Rilevamenti → Libreria di regole**, cerca `Windows` e fai clic su **Aggiungi** accanto alle regole che vuoi. Queste riguardano il dominio:

| Regola | Che cosa ti dice |
| --- | --- |
| **Password hashes of a Windows domain requested** | Qualcuno ha chiesto una copia dell'hash di ogni password, come fanno i controller di dominio tra loro (DCSync) |
| **Crackable Kerberos tickets requested for many services** | Qualcuno raccoglie ticket da cui si possono ricavare le password degli account di servizio (Kerberoasting) |
| **Group policy of a Windows domain changed** | Qualcuno ha creato, cambiato, eliminato o collegato un criterio di gruppo |
| **Windows account policy changed** | Qualcuno ha cambiato le regole per le password o per il blocco degli account |
| **Trust of a Windows domain changed** | Qualcuno ha aggiunto, cambiato o rimosso una relazione di trust con un altro dominio |
| **Windows auditing turned off** | Qualcuno ha disattivato una parte di ciò che Windows registra |
| **Member added to a Windows administrators group** | Qualcuno è diventato amministratore |
| **Windows account locked out** | Un account è stato bloccato dopo troppe password sbagliate |
| **Windows event log cleared** | Qualcuno ha cancellato il log Security o System |

### Stabilisci che cosa registra Windows

Le regole leggono ciò che Windows scrive nel log Security di ogni controller di dominio. Windows Server lascia disattivate due delle impostazioni di cui hanno bisogno: le modifiche alla directory e gli accessi Kerberos non riusciti. Attiva le quattro che contano solo su un controller di dominio, in PowerShell come amministratore:

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

Se un criterio di gruppo stabilisce i criteri di controllo avanzati dei tuoi controller di dominio, o vuoi che uno lo faccia, impostali invece lì, in **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**. Windows registra allora [solo ciò che i criteri di gruppo nominano](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq), quindi nomina tutto ciò che le regole leggono:

| Categoria | Impostazioni, e che cosa deve registrare ciascuna |
| --- | --- |
| Account Logon | Kerberos Authentication Service: esito negativo. Kerberos Service Ticket Operations: esito positivo |
| Account Management | Security Group Management: esito positivo. User Account Management: esito positivo e negativo |
| DS Access | Directory Service Access: esito positivo. Directory Service Changes: esito positivo |
| Logon/Logoff | Logoff: esito positivo. Logon: esito positivo e negativo |
| Policy Change | Authentication Policy Change: esito positivo |

Il log Security si riempie allora più in fretta e, una volta pieno, sovrascrive i suoi eventi più vecchi: dagli più dei 20 MB con cui parte se lo consulti all'indietro. La maggior parte resta sul controller di dominio. OneUptime non prende nessun accesso riuscito di rete o di servizio, dei ticket Kerberos solo quelli che si possono decifrare, e nessuna copia della directory fatta dai controller di dominio o da Microsoft Entra Connect (`MSOL_…`).
:::

## Controllare dalla rete

Un controller di dominio può sembrare sano da dentro mentre nessuno lo raggiunge. Aggiungi questi monitor, controllati dalla tua sonda personalizzata:

| Che cosa controllare | Monitor | Che cosa inserire |
| --- | --- | --- |
| La directory risponde | [Porta](/docs/monitor/port-monitor) | `dc01.corp.example.com` e la porta `389`, con **Richiedi una risposta LDAP** attivo. La porta `3268` è il catalogo globale, `88` è Kerberos |
| Il suo certificato per LDAP su TLS è valido e non scade a breve | [Certificato SSL](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`. Per un certificato della tua autorità, [cambia i criteri](/docs/monitor/ssl-certificate-monitor#risoluzione-dei-problemi) |
| I computer trovano i controller di dominio | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`, il tipo di record `SRV` e un controller di dominio come server DNS |
| Il suo orologio è giusto | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`. I criteri predefiniti avvisano a partire da un secondo; Kerberos rifiuta gli accessi a partire da cinque minuti |

## Provarlo

| Fai questo | Che cosa succede |
| --- | --- |
| Ferma Active Directory Web Services, usato solo dagli strumenti di amministrazione, su un controller di dominio per dieci minuti: `Stop-Service ADWS`, poi `Start-Service ADWS` | **Windows Service Stopped** apre un avviso dopo circa cinque minuti e lo risolve quando il servizio è in esecuzione |
| Crea un criterio di gruppo vuoto, poi eliminalo | **Group policy of a Windows domain changed** apre un caso |
| Accedi dieci volte in cinque minuti con una password sbagliata, su un solo computer e con un account di prova | **Brute force from one IP address** apre un caso |

## Risoluzione dei problemi

:::details I numeri della directory restano vuoti nella dashboard
Forse il controller di dominio esegue una tua configurazione del collector, che legge solo ciò che nomina: [Cambiare ciò che raccolgono gli host](/docs/telemetry/hosts#cambiare-ciò-che-raccolgono-gli-host) dice quali receiver copiare dalla predefinita di OneUptime. Se esegue la predefinita, guarda nel [log del suo collector](/docs/telemetry/hosts#controllare-il-collector-di-un-host), che a ogni avvio dice quali log e contatori non ha trovato.
:::

:::details Il criterio di gruppo vuoto non ha aperto nessun caso
Cerca gli eventi della sua creazione (`5137`) e della sua eliminazione (`5141`) sul controller di dominio in cui hai fatto la modifica:

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

Se non ce ne sono, il contenitore dei criteri di gruppo non ha nessuna voce di controllo. In **Active Directory Users and Computers** attiva **View → Advanced Features** e aggiungine una a **System → Policies**, per **Everyone**, **Success**, su **This object and all descendant objects**. Microsoft mostra [ogni clic per l'intero dominio](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing).
:::

:::details Un nostro servizio copia la directory, e ogni copia apre un caso
Un backup o una sincronizzazione delle password può avere un buon motivo per leggere gli hash. Apri la regola **Password hashes of a Windows domain requested** in **Rilevamenti → Regole di rilevamento** ed escludi il suo account in **Regola Sigma (YAML)**:

```yaml
detection:
  selection:
    EventID: 4662
    Properties|contains: 1131f6ad-9c07-11d1-f79f-00c04fc2dcd2
  filter_backup:
    SubjectUserName: svc-backup
  condition: selection and not filter_backup
```
:::

## Passi successivi

:::cards
- [Eventi di sicurezza](/docs/telemetry/security-events): Cerca in ciò che i tuoi controller di dominio hanno registrato e scrivi regole tue.
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id): Importa gli accessi e le modifiche del lato cloud della tua directory.
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr): Importa i suoi avvisi, compresi quelli di Defender for Identity sui tuoi controller di dominio.
- [Host](/docs/telemetry/hosts): Cambia ciò che raccolgono i tuoi host e tieni d'occhio i loro collector.
:::

# Active Directory

Erfahren Sie, wenn ein Domänencontroller oder einer seiner Dienste ausfällt, wenn Domänencontroller das Verzeichnis nicht mehr untereinander kopieren und wenn jemand versucht, die Domäne zu übernehmen. Auf Ihren Domänencontrollern läuft derselbe Collector wie auf Ihren anderen Windows-Hosts. Die Standardkonfiguration von OneUptime liest, was nur ein Domänencontroller hat; eine Konfiguration müssen Sie nicht schreiben.

:::cards
- [Was OneUptime Ihnen meldet](#was-oneuptime-ihnen-meldet): Jeder Ausfall einer Domäne und die Warnung, der Monitor oder die Regel dafür.
- [Einrichten](#einrichten): Sechs Schritte, zuerst der Collector.
- [Aus dem Netzwerk prüfen](#aus-dem-netzwerk-prüfen): Port, Zertifikat, DNS-Einträge und Uhr des Verzeichnisses.
- [Ausprobieren](#ausprobieren): Drei kleine Tests zeigen, dass es in Ihrer Domäne funktioniert.
:::

## Was OneUptime Ihnen meldet

| Was schiefgeht | Was es Ihnen meldet |
| --- | --- |
| Ein Domänencontroller fällt aus, oder sein Datenträger läuft voll | Die Warnungen **Host Stopped Reporting** und **High Filesystem Usage** |
| Einer seiner Dienste stoppt, etwa Active Directory Domain Services, Kerberos, DNS oder Netlogon | Die Warnung **Windows Service Stopped** |
| Domänencontroller kopieren das Verzeichnis oder seine Gruppenrichtlinien nicht mehr untereinander | [Eine Warnung zu den Fehlern, die sie protokollieren](#bei-fehlgeschlagener-replikation-warnen) |
| Das Verzeichnis nimmt keine Verbindungen an, sein Zertifikat läuft ab, seine DNS-Einträge fehlen oder seine Uhr geht falsch | [Monitore, die aus dem Netzwerk prüfen](#aus-dem-netzwerk-prüfen) |
| Jemand rät Passwörter, kopiert die Passwort-Hashes oder ändert eine Administratorengruppe, eine Gruppenrichtlinie oder eine Vertrauensstellung | [Sicherheitsregeln](#die-sicherheitsregeln-einschalten) |

> [!NOTE]
> OneUptime liest die Ereignisse und Leistungsindikatoren eines Domänencontrollers so, wie Microsoft sie dokumentiert. [Probieren Sie es](#ausprobieren) in Ihrer eigenen Domäne aus, bevor Sie sich darauf verlassen.

## Bevor Sie beginnen

- Domänencontroller mit Windows Server 2019 oder neuer, Administratorrechte auf jedem und ausgehendes HTTPS von ihnen zu Ihrer OneUptime-URL.
- Das Recht, die Gruppenrichtlinie Ihrer Domänencontroller zu bearbeiten, falls eine festlegt, [was Windows aufzeichnet](#festlegen-was-windows-aufzeichnet).
- Eine [benutzerdefinierte Sonde](/docs/probe/custom-probe) im selben Netzwerk, für die [Prüfungen aus dem Netzwerk](#aus-dem-netzwerk-prüfen).

## Einrichten

:::steps
### Domänencontroller hinzufügen

Öffnen Sie **Produkte → Infrastruktur → Hosts**, wählen Sie **Host hinzufügen** und dann **Windows**. Führen Sie den angezeigten Befehl auf jedem Domänencontroller aus, in einer als Administrator gestarteten PowerShell. [Einen Host hinzufügen](/docs/telemetry/hosts#einen-host-hinzufügen) erklärt seine Optionen.

Jeder Domänencontroller erscheint unter **Hosts**. Zusätzlich zu dem, was jeder Windows-Host sendet, sendet er die Fehler und Warnungen seiner Ereignisprotokolle Directory Service, DFS Replication und DNS Server und fünf Zahlen des Verzeichnisses: LDAP-Sitzungen, Bindungen und Suchen pro Sekunde, die Dauer der letzten erfolgreichen Bindung und die wartenden Replikationsvorgänge.

### Das Dashboard öffnen

Öffnen Sie **Produkte → Dashboards**, klicken Sie auf **Dashboard erstellen** und wählen Sie **Active Directory Dashboard**. Es zeigt Ihre Domänencontroller nebeneinander: diese Zahlen, ob die Dienste des Verzeichnisses laufen, die Fehler, die sie protokollieren, und wer Konten, Gruppen und Richtlinien geändert hat.

### Die Warnungen einschalten

Öffnen Sie einen der Domänencontroller unter **Hosts** und dort **Empfehlungen**. Wählen Sie **Flottenweit (Alle Hosts)**, markieren Sie **Host Stopped Reporting**, **High Filesystem Usage** und **Windows Service Stopped** und erstellen Sie sie. Jede ist ein einziger Monitor für alle Ihre Hosts, auch für die, die Sie später hinzufügen.

**Windows Service Stopped** überwacht die Dienste, die mit Windows starten. Welche Dienste des Verzeichnisses das sind, zeigt dieser Befehl auf einem Domänencontroller:

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### Bei fehlgeschlagener Replikation warnen

Ein Domänencontroller, der von den anderen nicht kopieren kann, meldet das in seinen Ereignisprotokollen mit einem dieser Ereignisse:

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

Lassen Sie sich davon mit einem [Logs-Monitor](/docs/monitor/logs-monitor) warnen:

1. Gehen Sie zu **Monitore** und klicken Sie auf **Monitor erstellen**. Klicken Sie auf **Weitere Monitortypen**, wählen Sie **Protokolle** und geben Sie einen Namen ein.
2. Wählen Sie **Eine Meldung erscheint** und lassen Sie **Meldung enthält** leer.
3. Öffnen Sie **Weitere Felder**. Fügen Sie unter **Nach Attributen filtern** das Attribut `winlog.event_id` hinzu, wählen Sie **stimmt überein** und fügen Sie die Zeile von oben ein. Fügen Sie ebenso `winlog.channel` mit `Directory Service OR DFS Replication` hinzu: Der DNS-Server hat ein eigenes `4012`. Fügen Sie unter **Gruppieren nach Attributen** `resource.host.name` hinzu.
4. Lassen Sie unter **Wann alarmieren** **Mehr als** `0` stehen und setzen Sie **Zeitfenster** auf **Letzte 24 Stunden**.
5. Lassen Sie unter **Was passiert** **Warnung erstellen** stehen und geben Sie der Warnung den Titel `Active Directory replication fails on {{resource.host.name}}`.

Jeder Domänencontroller hat seine eigene Warnung. Sie wird gelöst, sobald er einen Tag lang keines dieser Ereignisse protokolliert hat. Der Text des Ereignisses sagt, was fehlgeschlagen ist, und Microsoft erklärt, [wie Sie die Ursache finden](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems). `2213` und `4012` stammen von DFS Replication, das die Gruppenrichtlinien kopiert.

### Die Sicherheitsregeln einschalten

Klicken Sie unter **Produkte → Sicherheitsereignisse → Übersicht** auf **Empfohlenes aktivieren**. OneUptime findet dann Sicherheitsereignisse in den Protokollen Ihrer Hosts und meldet Ihnen, wenn jemand Passwörter rät. Für das Übrige öffnen Sie **Erkennungen → Regelbibliothek**, suchen Sie nach `Windows` und klicken Sie bei den gewünschten Regeln auf **Hinzufügen**. Diese betreffen die Domäne:

| Regel | Was sie Ihnen meldet |
| --- | --- |
| **Password hashes of a Windows domain requested** | Jemand hat eine Kopie aller Passwort-Hashes angefordert, wie es Domänencontroller untereinander tun (DCSync) |
| **Crackable Kerberos tickets requested for many services** | Jemand sammelt Tickets, aus denen sich die Passwörter von Dienstkonten knacken lassen (Kerberoasting) |
| **Group policy of a Windows domain changed** | Jemand hat eine Gruppenrichtlinie erstellt, geändert, gelöscht oder verknüpft |
| **Windows account policy changed** | Jemand hat die Regeln für Passwörter oder für das Sperren von Konten geändert |
| **Trust of a Windows domain changed** | Jemand hat eine Vertrauensstellung zu einer anderen Domäne hinzugefügt, geändert oder entfernt |
| **Windows auditing turned off** | Jemand hat einen Teil dessen abgeschaltet, was Windows aufzeichnet |
| **Member added to a Windows administrators group** | Jemand ist Administrator geworden |
| **Windows account locked out** | Ein Konto wurde nach zu vielen falschen Passwörtern gesperrt |
| **Windows event log cleared** | Jemand hat das Protokoll Security oder System gelöscht |

### Festlegen, was Windows aufzeichnet

Die Regeln lesen, was Windows in das Security-Protokoll jedes Domänencontrollers schreibt. Zwei der Einstellungen, die sie brauchen, lässt Windows Server ausgeschaltet: Änderungen am Verzeichnis und fehlgeschlagene Kerberos-Anmeldungen. Schalten Sie die vier Einstellungen ein, auf die es nur auf einem Domänencontroller ankommt, in einer als Administrator gestarteten PowerShell:

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

Falls eine Gruppenrichtlinie die erweiterte Überwachungsrichtlinie Ihrer Domänencontroller festlegt oder festlegen soll, stellen Sie es stattdessen dort ein, unter **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**. Windows zeichnet dann [nur noch auf, was Gruppenrichtlinien nennen](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq). Nennen Sie also alles, was die Regeln lesen:

| Kategorie | Einstellungen und was jede aufzeichnen muss |
| --- | --- |
| Account Logon | Kerberos Authentication Service: Fehler. Kerberos Service Ticket Operations: Erfolg |
| Account Management | Security Group Management: Erfolg. User Account Management: Erfolg und Fehler |
| DS Access | Directory Service Access: Erfolg. Directory Service Changes: Erfolg |
| Logon/Logoff | Logoff: Erfolg. Logon: Erfolg und Fehler |
| Policy Change | Authentication Policy Change: Erfolg |

Das Security-Protokoll füllt sich dann schneller und überschreibt seine ältesten Ereignisse, sobald es voll ist: Geben Sie ihm mehr als die anfänglichen 20 MB, wenn Sie darin zurückblicken. Das meiste davon bleibt auf dem Domänencontroller. OneUptime übernimmt keine erfolgreichen Netzwerk- oder Dienstanmeldungen, von den Kerberos-Tickets nur die, die sich knacken lassen, und keine Kopien des Verzeichnisses, die Domänencontroller oder Microsoft Entra Connect (`MSOL_…`) anfertigen.
:::

## Aus dem Netzwerk prüfen

Ein Domänencontroller kann von innen gesund aussehen, während ihn niemand erreicht. Fügen Sie diese Monitore hinzu und lassen Sie sie von Ihrer benutzerdefinierten Sonde prüfen:

| Was zu prüfen ist | Monitor | Was Sie eingeben |
| --- | --- | --- |
| Das Verzeichnis antwortet | [Port](/docs/monitor/port-monitor) | `dc01.corp.example.com` und den Port `389`, mit eingeschaltetem **LDAP-Antwort verlangen**. Port `3268` ist der globale Katalog, `88` ist Kerberos |
| Sein Zertifikat für LDAP über TLS ist gültig und läuft nicht bald ab | [SSL-Zertifikat](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`. Für ein Zertifikat Ihrer eigenen Zertifizierungsstelle [ändern Sie die Kriterien](/docs/monitor/ssl-certificate-monitor#fehlerbehebung) |
| Computer finden die Domänencontroller | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`, den Eintragstyp `SRV` und einen Domänencontroller als DNS-Server |
| Seine Uhr geht richtig | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`. Die Standardkriterien warnen ab einer Sekunde; Kerberos verweigert Anmeldungen ab fünf Minuten |

## Ausprobieren

| Tun Sie dies | Was folgt |
| --- | --- |
| Stoppen Sie Active Directory Web Services, das nur Verwaltungswerkzeuge nutzen, auf einem Domänencontroller für zehn Minuten: `Stop-Service ADWS`, dann `Start-Service ADWS` | **Windows Service Stopped** öffnet nach etwa fünf Minuten eine Warnung und löst sie, sobald der Dienst läuft |
| Erstellen Sie eine leere Gruppenrichtlinie und löschen Sie sie wieder | **Group policy of a Windows domain changed** öffnet einen Fall |
| Melden Sie sich innerhalb von fünf Minuten zehnmal mit einem falschen Passwort an, an einem Computer und mit einem Testkonto | **Brute force from one IP address** öffnet einen Fall |

## Fehlerbehebung

:::details Die Zahlen des Verzeichnisses bleiben im Dashboard leer
Auf dem Domänencontroller läuft vielleicht eine eigene Collector-Konfiguration, die nur liest, was sie nennt: [Ändern, was Hosts erfassen](/docs/telemetry/hosts#ändern-was-hosts-erfassen) sagt, welche Receiver Sie aus dem Standard von OneUptime kopieren. Läuft dort der Standard, sehen Sie in das [Protokoll des Collectors](/docs/telemetry/hosts#den-collector-eines-hosts-prüfen). Es sagt bei jedem Start, welche Protokolle und Leistungsindikatoren er nicht gefunden hat.
:::

:::details Die leere Gruppenrichtlinie hat keinen Fall geöffnet
Suchen Sie auf dem Domänencontroller, auf dem Sie die Änderung gemacht haben, nach den Ereignissen für das Erstellen (`5137`) und das Löschen (`5141`):

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

Gibt es keine, hat der Container der Gruppenrichtlinien keinen Überwachungseintrag. Schalten Sie in **Active Directory Users and Computers** **View → Advanced Features** ein und fügen Sie **System → Policies** einen hinzu, für **Everyone**, **Success**, auf **This object and all descendant objects**. Microsoft zeigt [jeden Klick für die ganze Domäne](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing).
:::

:::details Ein eigener Dienst kopiert das Verzeichnis, und jede Kopie öffnet einen Fall
Eine Datensicherung oder eine Passwortsynchronisierung kann die Hashes aus gutem Grund lesen. Öffnen Sie die Regel **Password hashes of a Windows domain requested** unter **Erkennungen → Erkennungsregeln** und nehmen Sie das Konto in **Sigma-Regel (YAML)** aus:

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

## Nächste Schritte

:::cards
- [Sicherheitsereignisse](/docs/telemetry/security-events): Durchsuchen Sie, was Ihre Domänencontroller aufgezeichnet haben, und schreiben Sie eigene Regeln.
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id): Importieren Sie die Anmeldungen und Änderungen der Cloud-Seite Ihres Verzeichnisses.
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr): Importieren Sie seine Warnungen, auch die von Defender for Identity auf Ihren Domänencontrollern.
- [Hosts](/docs/telemetry/hosts): Ändern Sie, was Ihre Hosts erfassen, und sehen Sie nach ihren Collectoren.
:::

# Hosts ohne Agent

Überwachen Sie Linux-, FreeBSD-, OpenBSD- und Windows-Server, SNMP-fähige Hosts und Appliances sowie Bare-Metal-BMCs, ohne Software auf dem Zielsystem zu installieren. Eine OneUptime-Sonde fragt jeden Host mit schreibgeschützten Befehlen ab und wandelt die erfassten Werte in dieselben OpenTelemetry-Metriken um, die der [OpenTelemetry Collector](/docs/telemetry/hosts) sendet. So funktionieren jede **Hosts**-Seite, jede Integritätsregel und jede Vorlage für den [Host-Monitor](/docs/monitor/host-monitor) genauso wie gewohnt.

:::cards
- [Collector oder Sonde?](#collector-oder-sonde): Agentenlose Abfrage mit dem OpenTelemetry Collector vergleichen.
- [Bevor Sie beginnen](#bevor-sie-beginnen): Eine benutzerdefinierte Sonde und schreibgeschützte Zugangsdaten mit minimalen Rechten einrichten.
- [Einen Host ohne Agent hinzufügen](#einen-host-ohne-agent-hinzufügen): Ein Zugangsdatenprofil erstellen, die Verbindung testen und dem Fingerabdruck vertrauen.
- [Fehlerbehebung](#fehlerbehebung): Fehler bei Fingerabdruck, Authentifizierung, Berechtigungen und Erreichbarkeit beheben.
:::

## So funktioniert es

```mermaid
flowchart TB
    OU["OneUptime"] -->|"fällige Hosts alle<br/>10 Sekunden abfragen"| P["Ihre Sonde"]
    P -->|"SSH, WinRM,<br/>SNMP oder Redfish"| H["Linux-, Windows-,<br/>SNMP- oder BMC-Host"]
    P -->|"OTLP-Metriken<br/>über HTTPS"| OU
    OU --> V["Host-Seiten, Integrität<br/>und Host-Monitore"]
```

Alle 10 Sekunden fragt Ihre Sonde bei OneUptime nach Hosts, die zur Erfassung fällig sind, sowie nach ausstehenden Verbindungstests. Für jeden fälligen Host verbindet sich die Sonde über das konfigurierte Protokoll mit schreibgeschützten Abfragen, übersetzt die Messwerte in die Standard-OpenTelemetry-Metriken `system.*`, `process.*`, `systemd.unit.state`, `windows.service.status` und `hw.*` und lädt sie zu OneUptime hoch. Alle vorhandenen Host-Ansichten, Integritätsprüfungen und Warnungsvorlagen werten diese Metriken identisch zu einem per Collector verwalteten Host aus.

## Collector oder Sonde?

| | OpenTelemetry Collector | Sonde (diese Seite) |
| --- | --- | --- |
| Software auf dem Host | `otelcol-contrib` und `opampsupervisor` | Keine |
| CPU, Arbeitsspeicher, Datenträger, Netzwerk, Prozesse, Dienste | Enthalten | Was [das Protokoll liest](#was-jedes-protokoll-liest) |
| Bare-Metal-Hardware (Netzteile, Lüfter, Temperatur, RAID) | Nicht enthalten | Enthalten (Redfish BMC) |
| Systemlogs, Windows-Ereignisprotokolle, kontinuierliche Profile | Enthalten | Nicht enthalten (jederzeit zum Collector wechseln) |
| Netzwerkrichtung | Ausgehendes HTTPS von jedem Host | Eingehend von Ihrer Sonde zu jedem Host |
| Größter Bericht pro Erfassung | Kein Limit | 16 MiB |
| Am besten geeignet für | Produktions-Hosts mit Bedarf an Logs und tiefer Telemetrie | Abgeschottete Hosts, Windows-Flotten, ältere Appliances, Bare-Metal-BMCs |

Sie können jeden Host auf seiner Seite **Einstellungen** jederzeit zwischen **Agentenlos (Sonde)** und **OpenTelemetry Collector** umstellen und dabei seinen Verlauf, seine Monitore, Beschriftungen und Verantwortlichen behalten.

### Was jedes Protokoll liest

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU, Arbeitsspeicher, Swap, Laufzeit | Ja | Ja | Ja | Ja |
| Lastdurchschnitt | Ja | Ja | Nein | Mit `UCD-SNMP-MIB` |
| Speicherplatz der Dateisysteme | Ja | Ja | Ja | Ja |
| Inodes der Dateisysteme | Ja | Ja | Nein | Nein |
| Netzwerkverkehr | Ja | Ja | Ja | Ja |
| Lesen und Schreiben auf Datenträgern | Ja | Ja | Ja | Nein |
| Anzahl der Prozesse | Nach Zustand | Nach Zustand | Insgesamt | Insgesamt |
| Top-Prozesse, sobald eingeschaltet | Ja | Ja | Ja | Nein |
| Dienste | systemd-Units | Nein | Windows-Dienste | Nein |

Redfish liest die Hardware eines Servers und nichts von seinem Betriebssystem. Bei SSH und WinRM steht im Ergebnis des Verbindungstests und auf der Seite **Einstellungen** des Hosts, was er nicht geliefert hat und warum.

## Bevor Sie beginnen

- **Eine Sonde, die Ihre Hosts erreichen kann.** Nutzen Sie eine [benutzerdefinierte Sonde](/docs/probe/custom-probe) in Ihrem privaten Netzwerk. In OneUptime Cloud erhalten gemeinsam genutzte Sonden niemals Host-Zugangsdaten. In einer selbst gehosteten Installation können auch die eigenen Sonden Ihrer Instanz Daten erfassen.
- **Schreibgeschützte Zugangsdaten für jedes Protokoll, das Sie nutzen möchten.** Erstellen Sie ein dediziertes Konto mit minimalen Rechten statt `root` oder einem Domänenadministrator:

:::tabs
@tab Linux / BSD (SSH)
Erstellen Sie einen dedizierten schreibgeschützten Benutzer ohne `sudo`, fügen Sie den öffentlichen Teil eines Ed25519-Schlüsselpaars zu seiner Datei `authorized_keys` hinzu und notieren Sie den SSH-Fingerabdruck des Hosts, damit Sie ihn bei der ersten Verbindung prüfen können:

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

Unter FreeBSD und OpenBSD legen Sie den Benutzer als root mit den Befehlen des Systems an:

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

Über TCP-Port `22` führt die Sonde nur lesende Befehle aus und nie `sudo`:

- **Linux:** `uname`, `hostname`, `nproc`, `df`, `ps`, `systemctl`, `cat` und `head`. Sie liest Dateien in `/proc` sowie `/etc/os-release`.
- **FreeBSD:** `uname`, `sysctl`, `df`, `swapinfo`, `netstat`, `iostat`, `ifconfig`, `ps`, `date`, `id` und `cat`.
- **OpenBSD:** `uname`, `sysctl`, `vmstat`, `systat`, `df`, `mount`, `swapctl`, `netstat`, `ifconfig`, `ps`, `date` und `cat`.

@tab Windows (WinRM)
Aktivieren Sie WinRM über HTTPS auf TCP-Port `5986` und erstellen Sie ein dediziertes lokales oder Active-Directory-Konto. Für CPU, Arbeitsspeicher, Datenträger, Netzwerk und Prozesse braucht es keine Administratorrechte:

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

Gewähren Sie dem Konto über `wmimgmt.msc` (oder per Gruppenrichtlinie in einer Domäne) die Rechte **Enable Account** und **Remote Enable** für den WMI-Namespace `root\cimv2`. Auf einem Domänencontroller sind die beiden Gruppen Gruppen der Domäne: Fügen Sie das Konto dort mit `Add-ADGroupMember` hinzu. Bevorzugen Sie **WinRM NTLM** (NTLMv2 über HTTPS `5986`) gegenüber **WinRM Basic**.

Windows-Dienste brauchen mehr. Über das Netzwerk listet Windows sie nur einem Administrator des Servers auf oder einem Konto, das [das Recht hat, sie aufzulisten und abzufragen](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights). Am besten nehmen Sie ein Domänenkonto: Über das Netzwerk hält Windows die Rechte eines lokalen Administrators zurück, solange `LocalAccountTokenFilterPolicy` nicht gesetzt ist. Wenn Sie auf Dienste verzichten, schalten Sie **Dienststatus erfassen** unter **Weitere Felder** aus, oder später auf der Seite **Einstellungen** des Hosts.

@tab SNMP
Konfigurieren Sie `snmpd` auf UDP-Port `161` mit einem schreibgeschützten SNMPv3-`authPriv`-Benutzer (SHA-256- oder SHA-512-Authentifizierung sowie AES-128- oder AES-256-Verschlüsselung). Verwenden Sie SNMPv2c-Community-Strings nur in isolierten Altsystem-Netzwerken:

```conf title="snmpd.conf"
rouser oneuptime priv
```

Die Sonde liest die Standard-OIDs `SNMPv2-MIB`, `HOST-RESOURCES-MIB`, `UCD-SNMP-MIB` und `IF-MIB`.

@tab Bare-Metal-BMC (Redfish)
Erstellen Sie in der BMC-Weboberfläche Ihres Servers (Dell iDRAC, HPE iLO, Supermicro BMC oder Lenovo XCC) einen Benutzer mit der Rolle **ReadOnly**, erreichbar über TCP-Port `443`.

Die Sonde ruft ausschließlich HTTP-`GET`-Endpunkte unter `/redfish/v1/` auf und erzeugt die Metriken `hw.host.power_state`, `hw.host.health`, `hw.power`, `hw.power_supply.status`, `hw.temperature`, `hw.temperature.status`, `hw.fan.speed`, `hw.fan.status` und `hw.disk.status`, die mit den Bare-Metal-Warnungsvorlagen von OneUptime zusammenarbeiten.
:::

## Einen Host ohne Agent hinzufügen

:::steps
### Zugangsdatenprofil erstellen

Öffnen Sie **Produkte → Infrastruktur → Hosts → Konfiguration → Zugangsdatenprofile** und erstellen Sie ein Profil für Ihr Protokoll und Ihre Authentifizierungsmethode. Ein einmal gespeichertes Profil können Sie für beliebig viele Hosts wiederverwenden.

### Host hinzufügen öffnen

Öffnen Sie **Produkte → Infrastruktur → Hosts**, klicken Sie auf **Host hinzufügen** und wählen Sie **Ohne Agent überwachen**.

### Protokoll, Sonde und Profil wählen

Wählen Sie **Linux / BSD (SSH)**, **Windows (WinRM / WMI)**, **SNMP** oder **Bare-Metal BMC (Redfish)**. Geben Sie die IP-Adresse oder den Hostnamen des Hosts ein, wählen Sie Ihre benutzerdefinierte Sonde und das Zugangsdatenprofil. Öffnen Sie **Weitere Felder**, um Port, TLS-Einstellung oder Erfassungsintervall (1 bis 60 Minuten) anzupassen und festzulegen, was erfasst wird: **Dienststatus erfassen** ist eingeschaltet, und **Top-Prozesse erfassen** ist aus, bis Sie es einschalten.

### Verbindung testen und Fingerabdruck vertrauen

Klicken Sie auf **Verbindung testen**. Die Sonde verbindet sich mit dem Host, prüft die Authentifizierung und meldet das erkannte Betriebssystem, CPU-Kerne, Arbeitsspeicher und Dateisysteme. Sie zeigt auch, was sie nicht lesen konnte und warum, etwa Dienste auf einem Host ohne systemd oder unter Windows ohne das Recht dazu.

Bei SSH-Hosts sowie selbstsignierten WinRM-HTTPS- oder Redfish-Zertifikaten stoppt der erste Test vor dem Senden der Zugangsdaten (oder die Zertifikatsprüfung schlägt fehl) und zeigt den SHA-256-Fingerabdruck des Hosts an. Vergleichen Sie den Fingerabdruck mit dem Host und klicken Sie auf **Diesem Fingerabdruck vertrauen und erneut testen**.

### Speichern und Überwachung starten

Klicken Sie auf **Speichern und Überwachung starten**. Der Host öffnet sich mit seiner Statuskarte **Agentenlose Datenerfassung (Sonde)**, die nach dem ersten erfolgreichen Abruf **Erfasst** anzeigt.
:::

## Viele Hosts auf einmal hinzufügen

### Massenimport (CSV oder Liste)

Öffnen Sie **Host hinzufügen → Ohne Agent überwachen** und wechseln Sie zu **Massenimport (CSV / Liste)**, um bis zu 250 Hosts in einem Durchgang mit gemeinsamem Protokoll, gemeinsamer Sonde und gemeinsamem Zugangsdatenprofil aufzunehmen. Fügen Sie einen Host pro Zeile oder eine CSV-Datei mit optionalen Spalten ein:

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### Infrastructure as Code (Terraform)

Sowohl `HostCredentialProfile` als auch `Host` stehen über die OneUptime-API und den Terraform-Provider bereit, wobei alle geheimen Attribute als nur schreibbar (write-only) und sensibel markiert sind:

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

## Sicherheit und Fingerabdruck-Pinning

- **Verschlüsselte, nur schreibbare Zugangsdaten.** Passwörter, private SSH-Schlüssel, SSH-Passphrasen, SNMP-Community-Strings und SNMPv3-Schlüssel werden ruhend verschlüsselt und niemals von der API oder dem Dashboard zurückgegeben. Sie werden erst im Arbeitsspeicher entschlüsselt, wenn sie über HTTPS an die zugewiesene Sonde gesendet werden.
- **Striktes Identitäts-Pinning.** SSH-Hostschlüssel und TLS-Zertifikate (WinRM HTTPS und Redfish) werden niemals blind akzeptiert. Pinnen Sie einen SHA-256-Fingerabdruck einmalig; ändert sich der Schlüssel oder das Zertifikat des Hosts später, pausiert die Erfassung sofort mit `HostKeyChanged` oder `CertificateChanged`, bis Sie den neuen Fingerabdruck prüfen und auf **Neuem Fingerabdruck vertrauen und erneut versuchen** klicken.
- **Automatischer Aussperrungsschutz.** Bei `AuthenticationFailed` pausiert OneUptime geplante Abfragen sofort, anstatt fehlerhafte Zugangsdaten erneut zu versuchen, und verhindert so Active-Directory-Kontosperrungen und `fail2ban`-Sperren. Korrigieren Sie das Zugangsdatenprofil und klicken Sie auf **Erneut versuchen**.

## Zwischen Sonde und Collector wechseln

Öffnen Sie die Seite **Einstellungen** eines beliebigen Hosts:

- Klicken Sie bei einem agentenlosen Host auf **Zum Collector wechseln** und führen Sie dann den Befehl von der Seite **Collector** des Hosts auf der Maschine aus. Er installiert den [OpenTelemetry Collector](/docs/telemetry/hosts) für Logs, Windows-Ereignisprotokolle oder kontinuierliches Profiling und sagt, welcher Host die Maschine ist (`--host-name`): Der Host behält seinen Verlauf, seine Monitore, Beschriftungen und Verantwortlichen, egal wie sich die Maschine selbst nennt.
- Klicken Sie bei einem Collector-Host auf **Zu Agentenlos (Sonde) wechseln**, wählen Sie Protokoll, Sonde und Zugangsdatenprofil und stoppen Sie den Collector, sobald der erste Abruf der Sonde erfolgreich war.

## Referenz

| Einstellung | Standard | Limit oder Hinweise |
| --- | --- | --- |
| Erfassen alle | 1 Minute | Ganze Minuten von 1 bis 60. Ein Host, der seltener als alle 5 Minuten gelesen wird, gilt erst als **Meldet nicht**, wenn zwei Messungen hintereinander fehlen, nicht schon nach 15 Minuten, und sein Monitor [Host Stopped Reporting](/docs/monitor/host-monitor) wartet ebenso lange. |
| Gleichzeitige Erfassungen pro Sonde | 16 | Langsamere Erfassungen stauen sich nie auf |
| Größter Bericht pro Erfassung | 16 MiB | Nutzen Sie für größere Hosts den OpenTelemetry Collector |
| Timeouts für Verbindungstests | 90 Sekunden bis zum Start, 120 Sekunden Laufzeit | Bis zu 10 aktive Tests pro Projekt |
| Erfasste Top-Prozesse | Keine, bis Sie **Top-Prozesse erfassen** einschalten, dann 25 | 1 bis 100, mit `maxProcesses` in den `collectionOptions` des Hosts über die API oder Terraform |
| CSV-Massenimport | 1 Stapel | Bis zu 250 Hosts pro Import |

## Fehlerbehebung

:::details Hostschlüssel oder TLS-Zertifikat ist nicht vertrauenswürdig oder hat sich geändert
Präsentiert der Host einen nicht gepinnten SSH-Schlüssel (`HostKeyUntrusted`) oder ein selbstsigniertes TLS-Zertifikat (`CertificateUntrusted`), überprüfen Sie seinen SHA-256-Fingerabdruck auf dem Zielsystem und vertrauen Sie ihm in OneUptime. Wurde der Schlüssel oder das Zertifikat rotiert (`HostKeyChanged` oder `CertificateChanged`), bestätigen Sie, dass die Rotation beabsichtigt war, und klicken Sie auf der Seite **Einstellungen** des Hosts auf **Neuem Fingerabdruck vertrauen und erneut versuchen**.
:::

:::details Authentifizierung fehlgeschlagen und Erfassung pausiert
OneUptime pausiert Abfragen bei `AuthenticationFailed` automatisch, um Active-Directory-Kontosperrungen und `fail2ban`-Sperren zu verhindern. Prüfen Sie Benutzername, Domäne, Schlüssel oder SNMPv3-Schlüssel unter **Hosts → Konfiguration → Zugangsdatenprofile** und klicken Sie dann auf der Seite **Einstellungen** des Hosts auf **Erneut versuchen**.
:::

:::details Zugriff verweigert beim Lesen von Metriken oder Diensten
Prüfen Sie, ob der Linux-Benutzer `/proc` lesen und `systemctl list-units` ausführen kann, ob das Windows-Konto den Gruppen `Remote Management Users` und `Performance Monitor Users` mit schreibgeschütztem Zugriff auf `root\cimv2` angehört oder ob der Redfish-Benutzer die Rolle **ReadOnly** besitzt. Wird nur ein Teil verweigert, etwa Windows-Dienste, wird der Rest erfasst, und die Seite **Einstellungen** des Hosts listet auf, was fehlt und warum.
:::

:::details Host nicht erreichbar oder Verbindungs-Timeout
Vergewissern Sie sich, dass Ihre benutzerdefinierte Sonde den Ziel-Host über TCP `22` (SSH), TCP `5986` (WinRM HTTPS), UDP `161` (SNMP) oder TCP `443` (Redfish) erreichen kann und Host-Firewalls den Datenverkehr von der IP-Adresse der Sonde zulassen.
:::

:::details Die Sonde hat den Verbindungstest nicht übernommen
Prüfen Sie, ob Ihre ausgewählte benutzerdefinierte Sonde verbunden und auf ein OneUptime-Release aktualisiert ist, das agentenlose Host-Erfassung unterstützt. Ein Test läuft nach 90 Sekunden ab, wenn keine Sonde ihn übernimmt.
:::

:::details Ein Host steht nach dem Wechsel zum Collector zweimal in der Liste
Der Collector wurde mit einem Befehl installiert, der nicht sagt, welcher Host die Maschine ist, etwa mit dem unter **Host hinzufügen**, und die Maschine nennt sich anders, als der Host in OneUptime heißt: zum Beispiel `web-prod-01` statt `web-prod-01.example.com`. Führen Sie den Befehl von der Seite **Collector** des ersten Hosts auf der Maschine aus und löschen Sie dann den zweiten Host. Bei einem von Hand eingerichteten Collector setzen Sie stattdessen `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` in seiner Umgebung; `NAME` ist der **Hostname (host.name)** auf der Seite **Einstellungen** des ersten Hosts.
:::

## Nächste Schritte

:::cards
- [Hosts](/docs/telemetry/hosts): Den verwalteten OpenTelemetry Collector mit einem Befehl installieren.
- [Host-OpenTelemetry-Collector](/docs/telemetry/host-otel-collector): `otelcol-contrib` manuell für Logs und eigene Scraper konfigurieren.
- [Host-Monitor](/docs/monitor/host-monitor): Bei CPU, Arbeitsspeicher, Datenträgern, Diensten und Bare-Metal-BMC-Hardware alarmieren.
- [Benutzerdefinierte Sonde](/docs/probe/custom-probe): Eine benutzerdefinierte Sonde in Ihrem privaten Netzwerk bereitstellen.
:::

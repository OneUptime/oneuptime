# NeuVector

Empfangen Sie Container-Laufzeitwarnungen und CVE-Scanberichte von [NeuVector](https://open-docs.neuvector.com/) (SUSE Security) in den Sicherheitsereignissen von OneUptime, sobald sie auftreten, verknüpfen Sie Befunde mit den von Ihnen überwachten Kubernetes-Clustern und -Knoten, und isolieren Sie kompromittierte Container über Sicherheits-Playbooks. Der JSON-Webhook von NeuVector sendet Ereignisse ausgehend über HTTPS mit HTTP Basic Auth an eine NeuVector-Verbindung, sodass nichts abgefragt wird und Ihr Controller niemals eingehenden Internetzugriff benötigt, sofern Sie keine Container-Isolierung aktivieren.

:::cards
- [Die Verbindung einrichten](#die-verbindung-einrichten): Eine NeuVector-Verbindung anlegen, ihren JSON-Webhook konfigurieren und Response Rules zuweisen.
- [Was empfangen wird](#was-empfangen-wird): Wie NeuVector-Bedrohungen, Vorfälle, Verstöße, CVE-Berichte und Compliance-Befunde auf OCSF-Ereignisse und Entitätsrisiko abgebildet werden.
- [Container mit Playbooks isolieren](#container-mit-playbooks-isolieren): Kompromittierte Container und Kubernetes-Pods mit Genehmigung, Geschützten Entitäten und Ein-Klick-Freigabe isolieren.
- [Fehlerbehebung](#fehlerbehebung): Was jeder Fehler bedeutet und wie Sie ihn beheben.
:::

## So funktioniert es

```mermaid title="Von einem NeuVector-Ereignis zum Sicherheitsfall und zur Quarantäne"
flowchart TB
    nv["NeuVector löst Warnung<br/>oder CVE-Bericht aus"] --> rule["Response Rule startet<br/>Webhook oneuptime"]
    rule --> ingest["POST an OneUptime<br/>mit Basic Auth"]
    ingest --> event["Als OCSF gespeichert,<br/>mit Cluster verknüpft"]
    event --> play["Öffnet Fall oder<br/>erhöht Entitätsrisiko"]
```

Die Response Rules von NeuVector senden passende Sicherheitsereignisse und CVE-Scanberichte über einen JSON-Webhook an die Aufnahme der Sicherheitsereignisse von OneUptime (`/security-events/v1/ingest?connection=<id>&format=neuvector`). Da sich NeuVector-Webhooks per HTTP Basic Auth statt mit benutzerdefinierten Headern authentifizieren, akzeptiert OneUptime den Benutzernamen `oneuptime` mit Ihrem Server-Telemetrie-Ingestion-Schlüssel als Passwort, sodass das Geheimnis aus der URL herausbleibt.

- Laufzeit-Bedrohungen, Vorfälle, Netzwerkrichtlinienverstöße und abgelehnte Admission-Control-Ereignisse werden als [OCSF](https://schema.ocsf.io/)-Ereignisse Detection Finding (Klasse `2004`) gespeichert und eröffnen Fälle ab dem für die Verbindung eingestellten Schweregrad **Fälle eröffnen ab**.
- CVE-Scanberichte (`Container.Scan.Report`, `Host.Scan.Report`, `Registry.Scan.Report`, `Platform.Scan.Report`) werden als Vulnerability Finding-Ereignisse (Klasse `2002`) gespeichert. Sie eröffnen nicht bei jedem Scan einen lauten Fall; stattdessen fügen sie dem **Entitätsrisiko** des betroffenen Knotens einmal pro Berichtstyp Risikopunkte hinzu, sodass schwerwiegende CVEs zusammen mit Laufzeitwarnungen einen Fall eröffnen, sobald das Risiko Ihren Schwellenwert überschreitet.
- Compliance-Verstöße werden als Compliance Finding-Ereignisse (Klasse `2003`) gespeichert und fließen auf dieselbe Weise in **Entitätsrisiko** ein.
- Die Ereignisse `Container.Quarantined` und `Container.Unquarantined` werden als Informational-Ereignisse gespeichert und eröffnen niemals Fälle, wodurch Rückkopplungsschleifen verhindert werden, wenn OneUptime einen Workload isoliert.

## Bevor Sie beginnen

- In OneUptime die Rolle Projektinhaber, Projektadministrator oder Sicherheits-Administrator. Sicherheits-Mitglied und Sicherheits-Betrachter sehen Verbindungen, können sie aber nicht ändern.
- NeuVector 5.x (geschrieben anhand von NeuVector v5.7.0) mit Zugriff auf `Settings > Configuration > Webhooks` und `Policy > Response Rules`.
- Ausgehendes HTTPS vom NeuVector-Controller zu Ihrer OneUptime-Installation.
- Um Container auch über Playbooks zu isolieren: OneUptime muss die REST-API des NeuVector-Controllers erreichen können (üblicherweise Port `10443`) und über einen NeuVector-API-Schlüssel (oder ein Benutzerkonto) mit Berechtigung zum Anzeigen und Isolieren von Workloads verfügen.

## Die Verbindung einrichten

:::steps
### Die Verbindung in OneUptime hinzufügen

Öffnen Sie **Produkte → Sicherheitsereignisse → Verbindungen** (`/dashboard/{projectId}/security-events/connections`), klicken Sie auf **Verbindung hinzufügen**, wählen Sie **NeuVector** und klicken Sie auf **Weiter**. Um ausschließlich Warnungen und CVE-Berichte zu empfangen, lassen Sie alle Controller-Einstellungen leer; um die Container-Isolierung zu aktivieren, füllen Sie die Controller-Einstellungen unten aus.

### Vor dem Speichern testen

Klicken Sie unter **Vor dem Speichern testen** auf **Diese Einstellungen testen**. Ist keine Controller-URL eingetragen, bestätigt der Test den reinen Push-Modus, ohne ausgehende Anfragen zu senden. Ist eine Controller-URL eingetragen, prüft OneUptime die Konnektivität, die TLS-Verifizierung, die Authentifizierung und den Lesezugriff auf Workloads. Klicken Sie auf **Weiter**, geben Sie der Verbindung im Schritt **Warnungen** einen **Name**, wählen Sie **Fälle eröffnen ab** und speichern Sie.

### JSON-Webhook in NeuVector hinzufügen

Das Speichern der Verbindung öffnet **Warnungen senden** (das Sie später jederzeit aus der Zeile der Verbindung erneut öffnen können). Wählen Sie einen Server-Ingestion-Schlüssel, öffnen Sie dann in der NeuVector-Konsole `Settings > Configuration > Webhooks`, klicken Sie auf `Add`, aktivieren Sie `Use Basic Auth` und geben Sie ein:

| NeuVector-Feld | Wert |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | Ihr OneUptime-Ingestion-Schlüssel für Server-Telemetrie |

### Response Rules zuweisen

Öffnen Sie `Policy > Response Rules` und fügen Sie Regeln hinzu, deren `Actions` `webhook` mit dem Ziel `oneuptime` enthalten:

- Regel `Security Event`: erfasst Laufzeit-Bedrohungen, Prozess-/Datei-/Rechtevorfälle und Verstöße gegen Netzwerkrichtlinien.
- Regel `CVE Report` (optional): leitet Schwachstellen-Scanberichte für Container, Hosts, Registries und Plattformen weiter.

Sobald ein passendes Ereignis ausgelöst wird, zeigt **Warnungen senden** die Ankunftszeit an und verlinkt direkt auf **Warnungen anzeigen**.
:::

| Einstellung | Was Sie eintragen |
| --- | --- |
| **Controller-URL** | Nur zum Isolieren von Containern: wo OneUptime die REST-API des NeuVector-Controllers über `https` erreicht (üblicherweise Port `10443`), etwa `https://neuvector-controller.example.com:10443`. |
| **Benutzername** | Unter **Weitere Felder**, optional: nur bei Anmeldung mit einem NeuVector-Benutzerkonto statt eines API-Schlüssels. Benötigt eine Rolle mit Berechtigung zum Isolieren von Workloads. |
| **API-Schlüssel** | Nur zum Isolieren von Containern: ein NeuVector-API-Schlüssel im Format `name:secret` mit Berechtigung zum Anzeigen und Isolieren von Workloads. Gegenüber Benutzername und Passwort empfohlen; im Ruhezustand verschlüsselt und nie von der API zurückgegeben. |
| **Passwort** | Unter **Weitere Felder**, optional: das Passwort für das obige NeuVector-Benutzerkonto, wenn kein API-Schlüssel verwendet wird. Im Ruhezustand verschlüsselt und nie von der API zurückgegeben. |
| **CA-Zertifikat** | Unter **Weitere Felder**, optional: das Zertifikat Ihrer Cluster- oder privaten CA im PEM-Format, wenn sie das Zertifikat des Controllers signiert hat. OneUptime prüft das TLS-Zertifikat des Controllers dagegen und überspringt die TLS-Verifizierung nie. |

## Was empfangen wird

Jedes NeuVector-Ereignis wird mit Anbieter und Produkt `NeuVector` gespeichert und auf OCSF abgebildet:

| NeuVector-Payload | OCSF-Klasse | Eröffnet Fälle | Fließt in Entitätsrisiko ein |
| --- | --- | --- | --- |
| Bedrohungen (`threat_id`, IPS/WAF/DLP) | Detection Finding (`2004`) | Ab **Fälle eröffnen ab** | Ja |
| Laufzeitvorfälle (Prozess, Rechte, Datei, Tunnel, Paket) | Detection Finding (`2004`) | Ab **Fälle eröffnen ab** | Ja |
| Netzwerkrichtlinienverstöße (`policy_action`) | Detection Finding (`2004`) | Ab **Fälle eröffnen ab** | Ja |
| Admission Control (`Denied`, `Violation`) | Detection Finding (`2004`) | Ab **Fälle eröffnen ab** | Ja |
| CVE-Scanberichte (`*.Scan.Report`) | Vulnerability Finding (`2002`) | Über Schwellenwert des Entitätsrisikos | Ja (einmal pro Berichtstyp) |
| Compliance-Verstöße (`Compliance.*.Violation`, CIS) | Compliance Finding (`2003`) | Über Schwellenwert des Entitätsrisikos | Ja (einmal pro Prüftyp) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding (`2004`, Informational) | Nie | Nein |
| `Exposure.Report` (falls über JSON-Syslog weitergeleitet) | Network Activity (`4001`, Informational) | Nie | Nein |

Jedes Ereignis verknüpft sich mit der Infrastruktur, die OneUptime bereits überwacht:

- `host_name` füllt **Quell-Host** und **Ziel-Host** und verknüpft direkt mit **Hosts**, **Kubernetes-Knoten** und **Entitätsrisiko** in OneUptime.
- `cluster_name` wird in Observables und `k8s.cluster.name` gespeichert und verknüpft mit Ihrem **Kubernetes-Cluster** sowie jedem **Vorfall**, der ihn betrifft.
- Container- und Pod-Workloads werden als **Container**-Entitäten im Format `<namespace>/<workload_name>` (oder `<workload_name>` für eigenständige Container) angehängt, sodass Fälle pro kompromittiertem Pod gruppiert werden, statt unzusammenhängende Pods auf demselben Knoten zusammenzuführen.
- Kritische und hohe CVE-IDs aus Scanberichten werden in `neuvector.cve.*`-Attributen und Observables gespeichert, sodass Sie clusterübergreifend nach jeder CVE suchen können.

## Container mit Playbooks isolieren

Sobald Ihre NeuVector-Verbindung eine **Controller-URL** und Anmeldedaten konfiguriert hat, können Sicherheits-Playbooks kompromittierte Container isolieren und wieder freigeben:

- **Container in NeuVector isolieren** — löst die **Container**-Entität des Falls in NeuVector auf und ruft `PATCH /v1/workload/{id}` mit `{"config": {"quarantine": true}}` auf, wodurch der gesamte Netzwerkverkehr zu und von diesem Pod blockiert wird. Da es sich um eine eingreifende Aktion handelt, wartet sie standardmäßig auf eine Genehmigung.
- **Container in NeuVector freigeben** — hebt die Quarantäne auf (`{"config": {"quarantine": false}}`), auch als Ein-Klick-Rückgängig-Aktion **Freigeben** direkt in der Playbook-Ausführung verfügbar.

Wichtige Sicherheitsmechanismen:

- **Nur Container und Pods:** Die REST-API von NeuVector isoliert Container- und Pod-Workloads, keine Kubernetes-Worker-Knoten oder Linux-Hosts. Reine Host-Warnungen werden niemals an die NeuVector-Quarantäne gesendet.
- **Auflösung von Pod-Containern:** In Kubernetes akzeptiert NeuVector die Quarantäne nur am Pod-Container (`share_ns_with` leer). Verweist eine Container-ID auf einen untergeordneten Anwendungs-Container, folgt OneUptime automatisch `share_ns_with`, um den Pod-Container zu isolieren.
- **Schutz vor Mehrdeutigkeit:** Passt ein reiner Containername ohne Namespace zu mehreren laufenden Pods in verschiedenen Namespaces, rät OneUptime nicht und lässt den Schritt eindeutig fehlschlagen, statt den falschen Pod zu isolieren.
- **Geschützte Entitäten:** Fügen Sie kritische Namespaces oder Workloads unter **Sicherheitsereignisse → Geschützte Entitäten** mit dem Typ **Container** hinzu (zum Beispiel `kube-system/*` oder `neuvector/*`), damit Playbooks sie niemals isolieren.

## Fehlerbehebung

| Symptom | Ursache und Lösung |
| --- | --- |
| Webhook liefert HTTP `401` zurück | Prüfen Sie, ob `Use Basic Auth` in NeuVector mit dem Benutzernamen `oneuptime` und einem aktiven Server-Telemetrie-Ingestion-Schlüssel als Passwort aktiviert ist. |
| Webhook liefert HTTP `400` zurück | Prüfen Sie, ob die URL `?connection=<id>&format=neuvector` wie aus **Warnungen senden** kopiert enthält und ob `Type` des NeuVector-Webhooks auf `JSON` gesetzt ist. |
| Controller-Test schlägt wegen eines nicht vertrauenswürdigen Zertifikats fehl | NeuVector-Controller nutzen auf Port `10443` häufig ein selbstsigniertes oder Cluster-CA-Zertifikat. Fügen Sie das Zertifikat der signierenden CA (PEM) unter **Weitere Felder → CA-Zertifikat** ein. |
| Quarantäne liefert HTTP `401` oder `403` zurück | Prüfen Sie, ob der **API-Schlüssel** im Format `name:secret` vorliegt, nicht abgelaufen ist und zu einer NeuVector-Rolle gehört, die Workloads anzeigen und isolieren darf. |
| Quarantäne meldet, dass der Workload nicht isoliert werden kann | Host-Network-Pods (`hostNetwork: true`) und die eigenen Systemcontainer von NeuVector haben `cap_quarantine: false` in NeuVector und können nicht isoliert werden. |

:::details NeuVector sendet seine Warnungen, aber keine wird gespeichert
OneUptime speichert, was NeuVector sendet, noch innerhalb der Anfrage, die es bringt, gleich ob Hintergrund-Worker laufen: Später wird nichts gespeichert. Kann eine Warnung nicht gespeichert werden, antwortet OneUptime mit `503` und `Retry-After`, und **Verbindung testen** zeigt eine fehlgeschlagene Prüfung **Security event storage**. Prüfen Sie bei einer selbst gehosteten Installation, ob ClickHouse läuft und die App es erreicht.
:::

## Nächste Schritte

:::cards
- [Sicherheitsereignisse](/docs/telemetry/security-events): Durchsuchen, verknüpfen und alarmieren Sie zu dem, was NeuVector sendet.
- [Sicherheitsfälle](/docs/telemetry/security-cases): Bearbeiten Sie die Fälle, die die Erkennungen von NeuVector eröffnen, und isolieren Sie Container über Playbooks.
- [Integrationsübersicht](/docs/integrations/index): Die anderen Tools, die Sie verbinden können.
:::

# CrowdSec

Empfangen Sie die Warnungen von [CrowdSec](https://www.crowdsec.net/) in den Sicherheitsereignissen von OneUptime, sobald CrowdSec sie auslöst, sperren Sie die Adressen auf der Sperrliste Ihres Projekts mit CrowdSec, und gleichen Sie Ihre Ereignisse mit den Adressen ab, die CrowdSec bannt. Das eigene Benachrichtigungs-Plugin von CrowdSec sendet jede Warnung an eine CrowdSec-Verbindung, die aus den Erkennungen von CrowdSec Fälle eröffnet. Sobald Sie das Sperren einschalten, bannt OneUptime jede Adresse und jedes Netzwerk, die Sie sperren, über die Local API von CrowdSec, stellt eine Challenge per Captcha, wo Ihre Bouncer eines zeigen können, und jeder Bouncer, der die Local API liest, setzt das durch. Bannt CrowdSec selbst eine Ihrer eigenen Adressen, sagt OneUptime das sofort. Ein Threat-Intel-Feed liest die Entscheidungen von CrowdSec so, wie ein Bouncer sie liest, sodass auch eine Anmeldung oder eine VPN-Sitzung von einer Adresse getroffen wird, die CrowdSec anderswo gebannt hat.

:::cards
- [Die Verbindung einrichten](#die-verbindung-einrichten): Eine Verbindung und die Benachrichtigung, die die Warnungen von CrowdSec an sie sendet.
- [Was empfangen wird](#was-empfangen-wird): Wie aus jeder CrowdSec-Warnung ein Sicherheitsereignis wird.
- [Adressen mit CrowdSec sperren](#adressen-mit-crowdsec-sperren): Die Adressen und Netzwerke auf Ihrer Sperrliste in CrowdSec bannen oder per Captcha mit einer Challenge belegen.
- [Ihre eigene CA und Maschinen mit Zertifikat](#eine-local-api-hinter-ihrer-eigenen-ca): Eine Local API erreichen, die Ihre eigene CA signiert hat, und sich mit einem TLS-Zertifikat anmelden.
- [Wenn CrowdSec Ihre eigene Adresse bannt](#wenn-crowdsec-eine-ihrer-eigenen-adressen-bannt): Der Fall, den es eröffnet, und die Lösung.
- [Die Entscheidungen von CrowdSec lesen](#die-entscheidungen-von-crowdsec-lesen): Die Adressen, die CrowdSec bannt, die Community-Sperrliste eingeschlossen, als Threat-Intel-Feed.
- [Die Sperrlisten von CrowdSec lesen](#die-sperrlisten-von-crowdsec-lesen): Die Listen, die die CrowdSec Console bereitstellt, als Threat-Intel-Feed.
- [Fehlerbehebung](#fehlerbehebung): Was jeder Fehler bedeutet und was zu ändern ist.
:::

## So funktioniert es

```mermaid title="Von der CrowdSec-Warnung zum Sicherheitsereignis"
flowchart TB
    crowdsec["CrowdSec löst eine<br/>Warnung aus"] --> profile["Ein Profil sendet sie<br/>an die Benachrichtigung<br/>oneuptime"]
    profile --> post["Das http-Plugin<br/>sendet sie an die<br/>Verbindung"]
    post --> event["Sie wird als<br/>Detection Finding<br/>gespeichert"]
```

Die Local API von CrowdSec übergibt jede Warnung, die ein Profil an eine Benachrichtigung sendet, an das Plugin dieser Benachrichtigung. Die Benachrichtigung der Verbindung nutzt das `http`-Plugin von CrowdSec: Es sendet die Warnung, im eigenen JSON von CrowdSec, mit Ihrem Ingestion-Schlüssel an die Aufnahme der Sicherheitsereignisse und nennt dabei die Verbindung. OneUptime speichert sie als [OCSF](https://schema.ocsf.io/)-Ereignis Detection Finding (Klasse `2004`), prüft sie gegen Ihre Erkennungsregeln und eröffnet einen Fall aus jeder eigenen Erkennung von CrowdSec, die den Wert **Fälle eröffnen ab** der Verbindung erreicht. Nichts wird abgefragt: Eine Warnung kommt Sekunden, nachdem CrowdSec sie ausgelöst hat, an.

## Bevor Sie beginnen

- In OneUptime die Rolle Projektinhaber, Projektadministrator oder Sicherheits-Administrator. Sicherheits-Mitglied und Sicherheits-Betrachter sehen Verbindungen, können sie aber nicht ändern.
- CrowdSec 1.5 oder neuer, mit seiner Local API und dem `http`-Benachrichtigungs-Plugin, das es mitbringt. Diese Seite ist anhand von CrowdSec v1.8.2 geschrieben.
- Ausgehendes HTTPS vom Host, auf dem die Local API von CrowdSec läuft, zu Ihrem OneUptime.
- Um auch Adressen zu sperren: eine Local API, die OneUptime erreichen kann, und eine Maschine für OneUptime, mit einem Passwort oder einem TLS-Client-Zertifikat (siehe [Adressen mit CrowdSec sperren](#adressen-mit-crowdsec-sperren)).
- Um die Entscheidungen von CrowdSec zu lesen: eine Local API, die OneUptime erreichen kann, und ein Bouncer für OneUptime (siehe [Die Entscheidungen von CrowdSec lesen](#die-entscheidungen-von-crowdsec-lesen)).

## Die Verbindung einrichten

:::steps
### Die Verbindung in OneUptime hinzufügen

Öffnen Sie **Produkte → Sicherheitsereignisse → Verbindungen** (`/dashboard/{projectId}/security-events/connections`), klicken Sie auf **Verbindung hinzufügen**, wählen Sie **CrowdSec** und klicken Sie auf **Weiter**. Um nur Warnungen zu empfangen, lassen Sie jede Einstellung aus der Tabelle unten leer; um auch Adressen zu sperren, füllen Sie sie aus.

### Vor dem Speichern testen

Klicken Sie unter **Vor dem Speichern testen** auf **Diese Einstellungen testen**. Ist keine Local API eingetragen, sagt der Test das und kontaktiert nichts; ist eine eingetragen, erreicht er die Local API, meldet sich als die Maschine an und speichert nichts. Klicken Sie dann auf **Weiter**, geben Sie der Verbindung im Schritt **Warnungen** einen **Name**, wählen Sie den Wert für **Fälle eröffnen ab** und legen Sie sie an.

### Die Benachrichtigung auf dem CrowdSec-Host speichern

Das Anlegen der Verbindung öffnet ihr **Warnungen senden**, das Sie später aus der Zeile der Verbindung wieder öffnen. Wählen Sie unter **Ingestion-Schlüssel auswählen** einen Schlüssel und speichern Sie dann die Benachrichtigung, die es zeigt, mit Ihrem Schlüssel und Ihrer Verbindung schon eingetragen, auf dem Host, auf dem die Local API von CrowdSec läuft:

```yaml title="/etc/crowdsec/notifications/oneuptime.yaml"
type: http
name: oneuptime

# info or quieter: at debug, CrowdSec logs each request's headers.
log_level: info

format: |
  {{.|toJson}}

url: https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=crowdsec
method: POST
headers:
  Content-Type: application/json
  x-oneuptime-token: YOUR_INGESTION_TOKEN
```

### Die Warnungen Ihrer Profile an diese Benachrichtigung senden

Fügen Sie in `/etc/crowdsec/profiles.yaml` `oneuptime` zu den `notifications` jedes Profils hinzu, dessen Warnungen OneUptime erhalten soll, und laden Sie CrowdSec dann neu:

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### Eine Testwarnung senden

```bash
sudo cscli notifications test oneuptime
```

**Warnungen senden** zeigt an, wann sie eintrifft, und **Warnungen anzeigen** öffnet sie in den Sicherheitsereignissen. Die Testwarnung ist ein Ereignis mit dem Schweregrad Informational und eröffnet keinen Fall.
:::

| Einstellung | Was Sie eintragen |
| --- | --- |
| **URL der Local API** | Nur zum Sperren von Adressen: wo OneUptime die Local API von CrowdSec erreicht, etwa `https://crowdsec.example.com:8080`. Nutzen Sie `https`, wo immer die Verbindung ein Netzwerk durchquert. |
| **Maschinen-ID** | Nur zum Sperren von Adressen: die Maschine, als die sich OneUptime mit einem Passwort anmeldet, angelegt auf dem CrowdSec-Host mit `sudo cscli machines add oneuptime --auto -f -`. Eine Maschine, die sich mit einem Zertifikat anmeldet, braucht keine. |
| **Adressen mit CrowdSec sperren** | Bei einer neuen Verbindung aus. Eingeschaltet bannt es die Adressen, Bereiche und Netzwerke auf Ihrer Sperrliste in CrowdSec und braucht die URL der Local API und eine Maschine (siehe [Adressen mit CrowdSec sperren](#adressen-mit-crowdsec-sperren)). |
| **Challenge per Captcha** | Bei einer neuen Verbindung aus. Eingeschaltet ist eine Challenge in CrowdSec eine Captcha-Entscheidung. Schalten Sie es nur ein, wenn Ihre Bouncer ein Captcha zeigen können: Ein Firewall-Bouncer kann das nicht und lässt die Adresse durch (siehe [Challenge per Captcha](#challenge-per-captcha)). |
| **Maschinenpasswort** | Nur zum Sperren von Adressen: das Passwort, das `cscli` für die Maschine ausgegeben hat. Lassen Sie es bei einer Maschine, die sich mit einem Zertifikat anmeldet, leer. Es wird verschlüsselt, nie von der API zurückgegeben und nie wieder angezeigt. Ersetzen Sie es mit **Anmeldedaten aktualisieren** an der Verbindung. |
| **CA-Zertifikat** | Unter **Weitere Felder**, optional: das Zertifikat Ihrer eigenen CA, in PEM, wenn sie das Zertifikat der Local API signiert hat. OneUptime prüft das Zertifikat der Local API dann dagegen (siehe [Eine Local API hinter Ihrer eigenen CA](#eine-local-api-hinter-ihrer-eigenen-ca)). |
| **Client-Zertifikat** | Unter **Weitere Felder**, optional: für eine Maschine, die sich mit einem TLS-Zertifikat statt mit einem Passwort anmeldet, ihr Zertifikat in PEM. |
| **Client-Schlüssel** | Unter **Weitere Felder**, mit dem Client-Zertifikat: sein privater Schlüssel in PEM, ohne Passphrase. Verschlüsselt wie das Passwort. |

Der Schritt **Warnungen** hat außerdem eine optionale **Beschreibung** und **Aktiviert**, das eingeschaltet beginnt. Eine nicht aktivierte Verbindung behält die Warnungen, die sie empfängt, als Ereignisse und eröffnet aus ihnen keinen Fall.

In einem Container kommt die Benachrichtigung in den Ordner, der unter `/etc/crowdsec/notifications/` eingehängt ist, und ein Neustart des Containers liest sie ein. Eine Kubernetes-Installation nennt sie in ihren Helm-Werten unter `config.notifications`, mit `profiles.yaml` daneben unter `config`.

## Was empfangen wird

Jede Warnung, die CrowdSec sendet, wird zu einem Ereignis Detection Finding (OCSF-Klasse `2004`), mit Anbieter und Produkt `CrowdSec`:

| CrowdSec-Feld | OneUptime-Spalte |
| --- | --- |
| `uuid`, oder ein Hash bei einer Warnung ohne | Ereignis-UID, nach der auch Duplikate verworfen werden |
| `stop_at`, oder `start_at` | Ereigniszeit |
| `scenario` | Regel-ID und Regelname: der Titel des Szenarios im CrowdSec Hub, oder sein Name |
| `source.ip`, oder `source.value` einer `Ip`-Warnung | IP des Hauptakteurs |
| `target_fqdn` oder `target_host` der Warnung oder ihrer Ereignisse, sonst die `machine`, die ihre Ereignisse nennen | Ziel-Host |
| `target_user`, `target_uri` | Zielbenutzer und Zielressource |
| Der `type` der ersten Entscheidung | Status: `Blocked` bei einem Bann, `Challenge` bei einem Captcha, `Logged` ohne Entscheidung oder im Simulationsmodus |
| Das Verhalten des Szenarios | Schweregrad, und seine MITRE-ATT&CK-Taktiken und -Techniken |
| Alles andere, etwa `source.cn`, `source.as_name` und `events_count` | `attributes`: die Felder der Warnung, flach gemacht zu Schlüsseln mit Punkten, ihre ersten 10 Ereignisse vollständig, und die Auswertung von OneUptime unter `crowdsec.` |

Eine CrowdSec-Warnung hat keinen eigenen Schweregrad, daher leitet OneUptime ihn davon ab, was das Szenario erkennt, so wie der CrowdSec Hub es kennzeichnet (`ssh:bruteforce`, `http:exploit`):

| Verhalten | Schweregrad |
| --- | --- |
| Ein Exploit, etwa eine CVE oder was die AppSec-Komponente blockiert hat, oder was ein Angreifer tut, sobald er drin ist | High |
| Brute Force, Denial of Service, Betrug, eine unmögliche Anmeldung oder ein Verhalten, das OneUptime nicht zuordnen kann | Medium |
| Scans, Sondierungen, Crawls, Bots, Spam und Änderungen aus Cloud-Audits | Low |
| Die eigenen Testszenarien von CrowdSec | Informational |

Mit **Fälle eröffnen ab** auf **Hoch und höher** eröffnen die Exploits von CrowdSec Fälle, und seine alltäglichen Banns von Scannern und Passwortratern bleiben Ereignisse für Ihre Erkennungsregeln. Nur die eigenen Erkennungen von CrowdSec eröffnen Fälle. Eine Entscheidung, die jemand mit `cscli` oder in der Console von CrowdSec hinzugefügt hat, eine Adresse auf einer Sperrliste von CrowdSec, die Testwarnung und die zurückkommenden eigenen Banns von OneUptime sind Informational und eröffnen keinen. Eine zweimal gesendete Warnung, wie `cscli notifications reinject` sie sendet, wird einmal gespeichert.

## Adressen mit CrowdSec sperren

Schalten Sie an einer Verbindung **Adressen mit CrowdSec sperren** ein, und die Adressen, Bereiche und Netzwerke auf der [Sperrliste](/docs/telemetry/security-cases#sperrliste) Ihres Projekts werden in CrowdSec gebannt. Jeder Bouncer, der seine Local API liest, etwa seine Firewall-, nginx- und Traefik-Bouncer, sperrt eine Adresse oder einen Bereich dort, wo er läuft, so wie er die eigenen Banns von CrowdSec durchsetzt. Sperren durchlaufen dieselben Genehmigungen, dieselben Grenzen der automatischen Reaktion und dasselbe **Aufheben** wie an jedem anderen Ort, an dem Ihre Sperrliste durchgesetzt wird.

Der Schalter ist bei einer neuen Verbindung aus. So schalten Sie ihn ein:

1. Legen Sie auf dem CrowdSec-Host eine Maschine für OneUptime an; der Befehl gibt ihr Passwort aus:

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. Lassen Sie OneUptime die Local API erreichen, die ohne andere Vorgabe auf `127.0.0.1:8080` lauscht: Setzen Sie `api.server.listen_uri` in der `config.yaml` von CrowdSec, stellen Sie sie über TLS oder hinter einem `https`-Proxy bereit, und lassen Sie die Adressen von OneUptime durch Ihre Firewall.
3. Bearbeiten Sie die Verbindung, tragen Sie **URL der Local API** und **Maschinen-ID** ein, setzen Sie das Passwort in **Maschinenpasswort**, schalten Sie **Adressen mit CrowdSec sperren** ein und speichern Sie. Eine Maschine, die sich mit einem TLS-Zertifikat anmeldet, gibt stattdessen ihr **Client-Zertifikat** und ihren **Client-Schlüssel** an (siehe [Mit einem TLS-Zertifikat anmelden](#mit-einem-tls-zertifikat-anmelden)). **Verbindung testen** prüft dann, dass sich die Maschine anmeldet und die Banns von OneUptime liest, ohne etwas zu ändern.

Wie ein Bann entsteht und wie er endet:

- Jede Sperre ist eine Bann-Entscheidung, erstellt so, wie `cscli decisions add` eine erstellt, unter dem Szenario `oneuptime/blocklist`. CrowdSec führt sie als manuelle Entscheidung, daher wird sie nie mit der Central API von CrowdSec geteilt, es sei denn, Sie teilen manuelle Entscheidungen. OneUptime liest und entfernt nur seine eigenen Banns, nie einen, den eine Person oder CrowdSec erstellt hat.
- Eine Sperre mit Ende ist ein Bann bis genau zu diesem Ende, und CrowdSec hebt ihn dann von selbst auf, ob OneUptime es erreichen kann oder nicht. Eine Sperre, die gilt, bis sie aufgehoben wird, ist ein Bann von 7 Tagen, der erneuert wird, sobald 3 Tage oder weniger übrig sind, sodass ein Bann, den OneUptime nicht mehr aufrechterhält, innerhalb einer Woche endet.
- **Aufheben** entfernt den Bann innerhalb einer Minute. Ein in CrowdSec entfernter Bann, durch `cscli decisions delete` oder einen Flush, wird innerhalb weniger Minuten neu erstellt, solange die Sperre besteht.
- Eine Adresse oder ein Bereich auf einer der Allowlists von CrowdSec wird nie gebannt: Die Sperre zeigt sie dort als nicht durchgesetzt, mit dem Namen der Allowlist, und ein schon erstellter Bann wird entfernt, sobald eine Allowlist die Adresse enthält.
- Die eigenen Adressen Ihres Projekts, etwa Ihre Proxys unter **Vertrauenswürdige Proxys**, Load Balancer und Edge-Netzwerke, werden nirgends gesperrt, auch nicht in CrowdSec. Bannt CrowdSec selbst eine davon, sagt OneUptime das (siehe [Wenn CrowdSec eine Ihrer eigenen Adressen bannt](#wenn-crowdsec-eine-ihrer-eigenen-adressen-bannt)).
- Eine Domäne, eine URL oder eine Datei wird nicht an CrowdSec gesendet.

Ist die Local API nicht erreichbar, ändert sich in CrowdSec nichts: Die Banns, die es hält, bleiben und enden, wenn sie enden. **Durchgesetzt bei** in der **Sperrliste** sagt, wann CrowdSec jede Sperre zuletzt gehalten hat und als was es sie hält, und OneUptime versucht es nach 1 Minute erneut und wartet dann jedes Mal doppelt so lange, bis zu 30 Minuten. Eine neue Sperre wartet, bis sie erstellt werden kann.

### Challenge per Captcha

Eine Challenge - **Challenge für dieses Netzwerk** unter Kampagnen, **Stattdessen Challenge** an einem Fall, eine Richtlinie der automatischen Reaktion, die eine Challenge stellt - ist in CrowdSec eine `captcha`-Entscheidung, sobald Sie an der Verbindung **Challenge per Captcha** einschalten. Sie wird erstellt, zurückgelesen, erneuert und aufgehoben wie ein Bann. Nur manche Bouncer zeigen ein Captcha:

| Bouncer | Was er mit einer `captcha`-Entscheidung tut |
| --- | --- |
| nginx, OpenResty | Zeigt ein Captcha, sobald er die Schlüssel eines Captcha-Anbieters hat (`CAPTCHA_PROVIDER`, `SITE_KEY`, `SECRET_KEY`). Bis dahin tut er, was sein `FALLBACK_REMEDIATION` vorgibt: bannen, sofern Sie es nicht geändert haben. |
| Traefik | Zeigt ein Captcha, sobald sein Captcha-Anbieter eingerichtet ist (`captchaProvider`, `captchaSiteKey`, `captchaSecretKey`), und bannt die Adresse bis dahin. |
| Cloudflare Worker | Zeigt Cloudflare Turnstile, in jeder Zone, deren `actions` `captcha` enthalten. |
| Firewall | Nichts: Er setzt nur Banns durch (`supported_decisions_types: [ban]`) und lässt die Adresse durch. |

Ist der Schalter aus, wird eine Challenge in CrowdSec nicht angewendet, und ihr **Durchgesetzt bei** sagt, wie Sie das ändern. Die Challenge einer Richtlinie der automatischen Reaktion, die dort, wo keine Challenge gehalten werden kann, auf eine Sperre zurückfällt, ist dort stattdessen ein Bann.

### Netzwerke anhand ihres AS

Ein ganzes Netzwerk anhand seines AS, wie **Challenge für dieses Netzwerk** unter Kampagnen es mit einer Challenge belegt, ist in CrowdSec eine Entscheidung mit dem Scope `AS`, ihr Wert nur die Nummer (`64500` für `AS64500`): ein Captcha, sobald **Challenge per Captcha** eingeschaltet ist, und ein Bann für eine Sperre des Netzwerks. Sie wird zurückgelesen, erneuert und aufgehoben wie die Entscheidung zu einer Adresse. Nur ein Bouncer, der die Local API nach AS-Entscheidungen fragt, setzt sie durch, etwa der Cloudflare Worker-Bouncer, der das AS jeder Anfrage abgleicht. Die Firewall-, nginx-, OpenResty- und Traefik-Bouncer lesen nur Adressen und Bereiche, und das **Durchgesetzt bei** der Sperre sagt das.

## Eine Local API hinter Ihrer eigenen CA

Stellt die Local API ein Zertifikat bereit, das Ihre eigene CA signiert hat (`api.server.tls.cert_file` in der `config.yaml` von CrowdSec), fügen Sie das Zertifikat dieser CA in **CA-Zertifikat** ein, unter **Weitere Felder** im Schritt **Anmeldedaten**, mit einer **URL der Local API**, die mit `https` beginnt. OneUptime prüft das Zertifikat der Local API dann nur gegen diese CA, wobei Name und Gültigkeitszeitraum weiterhin geprüft werden, und überspringt die Prüfung nie. Ohne sie wird das Zertifikat der Local API gegen die CAs geprüft, denen OneUptime bei jeder Anfrage vertraut.

### Mit einem TLS-Zertifikat anmelden

Eine Maschine kann sich mit einem TLS-Client-Zertifikat statt mit einem Passwort anmelden, dem mTLS von CrowdSec. Kein `cscli`-Befehl legt sie an: Die Local API erstellt die Maschine bei ihrer ersten Anmeldung, schon validiert, als `<the certificate's CN>@<OneUptime's address>`, wenn:

- `api.server.tls.ca_cert_path` in der `config.yaml` die CA nennt, die das Zertifikat signiert hat;
- die OU des Zertifikats eine ist, die `api.server.tls.agents_allowed_ou` aufführt: `agent-ou`, sofern Sie es nicht geändert haben.

Zum Beispiel mit dem Zertifikat und dem Schlüssel Ihrer CA:

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

Fügen Sie `oneuptime.crt` in **Client-Zertifikat** und `oneuptime.key` in **Client-Schlüssel** ein, lassen Sie **Maschinen-ID** und **Maschinenpasswort** leer und speichern Sie. OneUptime bewahrt beide auf wie ein Passwort: verschlüsselt, nie von der API zurückgegeben. Ein Schlüssel mit Passphrase wird abgelehnt: Speichern Sie ihn ohne, mit `openssl pkey -in oneuptime.key -out oneuptime-plain.key`. **Verbindung testen** nennt die Maschine, als die die Local API OneUptime angemeldet hat.

## Wenn CrowdSec eine Ihrer eigenen Adressen bannt

OneUptime sperrt nie eine Adresse, der Ihr Projekt als seiner eigenen vertraut - seine Proxys unter **Vertrauenswürdige Proxys**, Load Balancer, Edge-Netzwerke, Sonden und die Adressen, die seine Datensätze nennen -, weder in CrowdSec noch anderswo. CrowdSec trifft jedoch eigene Entscheidungen: Ein Szenario, das bei Verkehr auslöst, den Ihr eigener Proxy weiterleitet, kann die Adresse des Proxys bannen, und jeder Bouncer sperrt dann alle dahinter aus.

Enthält eine Warnung, die CrowdSec sendet, eine Entscheidung zu einer dieser Adressen - eine eigene von CrowdSec, die einer Person oder die einer Liste -, sagt OneUptime das sofort:

- das Sicherheitsereignis der Warnung beginnt damit, etwa mit `CrowdSec banned your own address 203.0.113.10.`, und sagt, was die Adresse ist; seine Attribute `oneuptime.crowdsec.own_address` nennen sie;
- ein eigener Fall wird eröffnet, High, unabhängig von **Fälle eröffnen ab** der Verbindung, und ein späterer Bann der Adresse kommt hinzu, solange er offen ist. Eine nicht aktivierte Verbindung eröffnet keinen;
- Ihre Sicherheits-Administratoren, oder Ihre Projektinhaber, wo es keinen gibt, erhalten eine E-Mail mit einem Link zum Fall.

Eine private Adresse zählt nur dort, wo einer Ihrer Datensätze sie nennt, etwa ein Bereich vertrauenswürdiger Proxys: Das eigene `crowdsecurity/whitelists` von CrowdSec hält private Bereiche standardmäßig heraus. Was eine Adresse schützt, wird nur dort genannt, wo jeder, der den Fall liest, es sehen darf, daher wird der Name eines Hosts oder einer Cloud-Ressource weggelassen.

Der **Reaktionsplan** des Falls enthält die Lösung:

1. **Bann von CrowdSec aufheben** beendet über die Verbindung jede Entscheidung, die für die Adresse in Kraft ist, wer auch immer sie getroffen hat: ein Klick, solange **Adressen mit CrowdSec sperren** eingeschaltet ist, für Projektinhaber, Projektadministratoren und Sicherheits-Administratoren. Sonst nennt der Schritt den Befehl, der auf dem CrowdSec-Host auszuführen ist:

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. Setzen Sie die Adresse auf dem CrowdSec-Host auf eine Allowlist (CrowdSec 1.6.8 oder neuer), damit sie nie wieder gebannt wird. Das Hinzufügen hebt auch die Entscheidungen von CrowdSec zu ihr sofort auf:

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

Gehört die Adresse einem Proxy, hat CrowdSec sie gebannt, weil es die Anfragen des Proxys als dessen eigene gelesen hat: Lassen Sie den Webserver hinter dem Proxy die Client-Adresse jeder Anfrage protokollieren (ihr `X-Forwarded-For`), damit CrowdSec den Client beurteilt.

## Die Entscheidungen von CrowdSec lesen

Ein [Threat-Intel-Feed](/docs/telemetry/threat-intelligence) der Quelle **CrowdSec-Entscheidungen** liest die Entscheidungen, die Ihre Local API hält, so wie einer ihrer Bouncer sie liest, und gleicht den Rest Ihrer Ereignisse mit ihnen ab: Eine Anmeldung, eine VPN-Sitzung oder ein Flow von einer Adresse, die CrowdSec bannt, wird getroffen, obwohl CrowdSec sie nie gesehen hat. Er liest jede Entscheidung, gleich wer sie getroffen hat: die eigenen Erkennungen von CrowdSec, die Community-Sperrliste, die nur eine Security Engine erhält, die Console und die Sperrlisten, die sie abonniert, und eine Person mit `cscli decisions add`.

:::steps
### Einen Bouncer für OneUptime anlegen

Legen Sie auf dem CrowdSec-Host einen eigenen Bouncer für OneUptime an; der Befehl gibt seinen API-Schlüssel aus:

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

Der Schlüssel eines Bouncers liest nur Entscheidungen. Verwenden Sie nie den Schlüssel eines anderen Bouncers wieder: Die Local API merkt sich, wo jeder Bouncer in seinen Entscheidungen steht, und zwei Leser eines Schlüssels würden jeweils verpassen, was dem anderen gesendet wurde.

### OneUptime die Local API erreichen lassen

Die Local API lauscht ohne andere Vorgabe auf `127.0.0.1:8080`: Setzen Sie `api.server.listen_uri` in der `config.yaml` von CrowdSec, stellen Sie sie über TLS oder hinter einem `https`-Proxy bereit, und lassen Sie die Adressen von OneUptime durch Ihre Firewall. Ein Feed prüft das Zertifikat der Local API gegen die CAs, denen OneUptime bei jeder Anfrage vertraut, und nimmt kein eigenes CA-Zertifikat an: Eine Local API, die Ihre eigene CA signiert hat, liest eine Verbindung (siehe [Eine Local API hinter Ihrer eigenen CA](#eine-local-api-hinter-ihrer-eigenen-ca)), kein Feed.

### Den Feed erstellen

Öffnen Sie **Produkte → Sicherheitsereignisse → Erkennungen → Threat Intel**, klicken Sie auf **Threat-Intel-Feed erstellen**, wählen Sie **CrowdSec-Entscheidungen** und tragen Sie seine **URL der Local API**, wie die `api_url` eines Bouncers, und den **Bouncer-API-Schlüssel** ein. Ein neuer CrowdSec-Feed wird alle 5 Minuten gelesen.
:::

So liest der Feed die Entscheidungen:

- Über den Entscheidungsstrom, `GET /v1/decisions/stream`, wie ein Bouncer: jede geltende Entscheidung bei seiner ersten Abfrage und einmal am Tag (`startup=true`), und dazwischen, was sich seit der letzten Abfrage geändert hat. Er fragt nach jeder Entscheidung (`dedup=false`), zu Adressen und Bereichen, und nach keiner der eigenen von OneUptime (`scenarios_not_containing=oneuptime/`).
- Jede Entscheidung ist ein Indikator, mit ihrem Szenario als Namen, solange die Entscheidung gilt: Er trifft nicht mehr, sobald die Entscheidung endet, ob abgefragt oder nicht. Eine mit `cscli decisions delete` gelöschte Entscheidung trifft ab der nächsten Abfrage nicht mehr.
- Eine Entscheidung zu einem Bereich, wie die Sperrlisten der Console sie treffen, wird von jeder Adresse darin getroffen. Eine Entscheidung im Simulationsmodus, die CrowdSec nirgends durchsetzt, wird nicht gelesen.
- Die eigenen Banns von OneUptime, unter dem Szenario `oneuptime/blocklist` erstellt, wenn [Adressen mit CrowdSec sperren](#adressen-mit-crowdsec-sperren) eingeschaltet ist, werden nie als Indikatoren zurückgelesen, sodass eine Sperre nie als Intel zurückkommt, die sie erneut sperrt.
- Schlägt eine Abfrage fehl, hat die Local API den Bouncer womöglich schon weitergesetzt, also liest die nächste Abfrage jede Entscheidung erneut. Ebenso die erste Abfrage nach einer neuen **URL der Local API** oder einem neuen **Bouncer-API-Schlüssel**.

Die Entscheidungen gehören CrowdSec: Sie dürfen, was Ihre Security Engine erhält, in Ihren eigenen Tools nutzen, aber nie weitergeben. Die Indikatoren eines Feeds werden nur mit den Ereignissen seines eigenen Projekts abgeglichen und nie mit einem anderen Projekt geteilt.

## Die Sperrlisten von CrowdSec lesen

Die CrowdSec Console stellt die Sperrlisten, die Ihre Organisation abonniert, als Integration vom Typ Raw IP List bereit: eine Adresse pro Zeile, hinter Benutzername und Passwort. Ein [Threat-Intel-Feed](/docs/telemetry/threat-intelligence) liest sie und gleicht Ihre Ereignisse mit ihnen ab:

1. Legen Sie in der CrowdSec Console eine Integration vom Typ Raw IP List an. Die IP-Aggregation darf eingeschaltet bleiben: Ein Bereich, den sie bildet, etwa `198.51.100.0/24`, wird von jeder Adresse darin getroffen. Kopieren Sie ihren Endpunkt, Benutzernamen und ihr Passwort.
2. Öffnen Sie in OneUptime **Produkte → Sicherheitsereignisse → Erkennungen → Threat Intel**, klicken Sie auf **Threat-Intel-Feed erstellen** und wählen Sie **Liste von Indikatoren**.
3. Fügen Sie den Endpunkt als **Listen-URL** ein, wählen Sie **Benutzername und Passwort** unter **Anmeldung** und fügen Sie beides ein. Im Community-Tarif von CrowdSec, der einen Download pro Tag erlaubt, setzen Sie **Abfrageintervall (Minuten)** auf `1440`.

Die Listen gehören CrowdSec: Sie dürfen sie in Ihren eigenen Tools nutzen, aber nicht weitergeben. OneUptime bietet keine eigene Liste an.

## Verbindung testen

**Verbindung testen** in der Zeile einer Verbindung und **Diese Einstellungen testen** im Formular laufen im API-Prozess, nicht in einem Hintergrund-Worker. Sie führen diese Prüfungen der Reihe nach aus:

| Prüfung | Was sie prüft |
| --- | --- |
| **Konfiguration** | Die Einstellungen sind entweder alle leer oder nennen eine Local API und eine Maschine - ihre ID und ihr Passwort oder ihr Client-Zertifikat und ihren Schlüssel - und sind wohlgeformt: jedes Zertifikat in PEM, der Client-Schlüssel der des Zertifikats, und über `https` genutzt. Schlägt das fehl, wird nichts kontaktiert. |
| **Reach CrowdSec's Local API** | `GET /health` antwortet, und über `https` ist ihr Zertifikat gültig: signiert von Ihrem **CA-Zertifikat**, wenn Sie eines angegeben haben. Ist keine Local API eingetragen, sagt die Prüfung, dass die Verbindung nur Warnungen empfängt, und die nächsten drei laufen nicht. |
| **Sign in to the Local API** | `POST /v1/watchers/login` nimmt die Maschine und ihr Passwort oder ihr Client-Zertifikat an und nennt die Maschine, als die sie angemeldet wurde. |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` antwortet, und wie viele Adressen und Bereiche sie enthalten. Eine Local API älter als 1.6.8, die keine hat, besteht. |
| **Block with CrowdSec** | Nur mit eingeschaltetem **Adressen mit CrowdSec sperren**: Die Maschine kann die Entscheidungen von OneUptime zurücklesen, und wie viele in Kraft sind. Die Prüfung ändert nichts. |
| **Background workers**, **Security event storage** | Die Seite von OneUptime selbst: Ein Prozess nimmt die Aufträge der Worker-Warteschlange an, die Ihre Sperren in CrowdSec eintragen, und der Speicher der Sicherheitsereignisse, in den die Warnungen von CrowdSec gehen, antwortet. |
| **Alerts received** | Für eine gespeicherte Verbindung: wann die letzte Warnung eingetroffen ist. Ist noch keine eingetroffen, ergibt das eine Warnung, mit dem Hinweis, wie Sie eine Testwarnung senden. |

Ein Test bannt oder entfernt nie etwas. **Bericht kopieren** kopiert die Prüfliste als JSON, ohne das Passwort oder Tokens.

## Fehlerbehebung

Die **Integrität** der Verbindung zeigt **Wartet auf Warnungen**, bis die erste Warnung eintrifft, danach **Empfängt Warnungen**, egal wie lange die nächste dauert; **Fälle pausiert** heißt, dass die Verbindung nicht aktiviert ist. CrowdSec schreibt, was das Plugin geantwortet hat, in sein eigenes Log, `/var/log/crowdsec.log`, als `HTTP server returned non 200 status code`.

:::details Keine Warnung kommt an
- Führen Sie `sudo cscli notifications list` aus: `oneuptime` muss aufgeführt und in einem Profil aktiv sein. Eine Benachrichtigung, die kein Profil nennt, sendet nichts.
- `401`: Der Ingestion-Schlüssel in `x-oneuptime-token` fehlt, ist falsch oder abgelaufen, und `422`: Er ist ausgeschaltet. Wählen Sie in **Warnungen senden** einen Schlüssel und kopieren Sie die Benachrichtigung erneut.
- `400`: Die Adresse nennt keine CrowdSec-Verbindung dieses Projekts. Kopieren Sie die Adresse aus **Warnungen senden** der Verbindung: Sie endet auf die ID der Verbindung.
- Gar nichts im Log: Der CrowdSec-Host kann Ihr OneUptime nicht erreichen. Prüfen Sie ausgehendes HTTPS von ihm und seinen Proxy.
:::

:::details Verbindung testen scheitert bei Reach CrowdSec's Local API
`CrowdSec Local API health check could not be completed` heißt, dass nichts geantwortet hat: Die Local API lauscht standardmäßig auf `127.0.0.1`, daher kann OneUptime sie erst erreichen, wenn `api.server.listen_uri` und Ihre Firewall es zulassen. Eine Warnung, dass sie über `http` antwortet, heißt, dass das Passwort der Maschine unverschlüsselt durch das Netzwerk geht: Stellen Sie die Local API über TLS bereit, oder setzen Sie einen `https`-Proxy davor.
:::

:::details Verbindung testen scheitert bei Sign in to the Local API
`CrowdSec Local API login failed (HTTP 401)` endet mit dem, was zu tun ist: Prüfen Sie Maschinen-ID und Passwort mit `sudo cscli machines list`, validieren Sie eine noch nicht validierte Maschine mit `sudo cscli machines validate oneuptime`, oder legen Sie eine Maschine an, die sich mit einem Passwort anmeldet. Speichern Sie ein neues Passwort mit **Anmeldedaten aktualisieren**.

Mit einem Client-Zertifikat sagt der Fehler, was die Local API verlangt hat: eine OU, die `api.server.tls.agents_allowed_ou` aufführt, ein Zertifikat, das die CA in `api.server.tls.ca_cert_path` signiert hat, oder keine Maschine, die sich unter demselben Namen mit einem Passwort anmeldet. Erstellen Sie das Zertifikat neu wie unter [Mit einem TLS-Zertifikat anmelden](#mit-einem-tls-zertifikat-anmelden), oder ändern Sie die `config.yaml` der Local API.
:::

:::details Ein Zertifikat wird abgelehnt
`The Local API's certificate is signed by a CA OneUptime does not trust`: Fügen Sie das Zertifikat der CA, die `api.server.tls.cert_file` signiert hat, in **CA-Zertifikat** ein. Enthält die Verbindung schon eines, ist es nicht das dieser CA: Fügen Sie das richtige ein. Ein Zertifikat, das abgelaufen ist, noch nicht gültig ist oder nicht für den Namen in der **URL der Local API** gilt, wird als solches benannt: Erneuern Sie es, prüfen Sie beide Uhren, oder erreichen Sie die Local API unter einem Namen, den ihr Zertifikat aufführt. OneUptime überspringt die Prüfung nie.

`The Local API refused the client certificate`: Signieren Sie es mit der CA in `api.server.tls.ca_cert_path`, oder erstellen Sie ein neues, wenn es abgelaufen ist oder widerrufen wurde. Ein Schlüssel mit Passphrase, oder einer, der nicht zum Zertifikat gehört, wird abgelehnt, bevor etwas kontaktiert wird.
:::

:::details Eine Sperre ist in CrowdSec nicht durchgesetzt
Fahren Sie mit der Maus über ihr **Durchgesetzt bei**: Es nennt eine Allowlist, die die Adresse enthält, eine Challenge, die CrowdSec nicht anwendet, solange **Challenge per Captcha** aus ist, oder den Fehler der Local API. Eine Sperre, die CrowdSec hält, sagt, als was es sie hält und welche Bouncer sie nicht durchsetzen: Ein Captcha zeigt der Firewall-Bouncer nicht, und ein Netzwerk anhand seines AS setzt nur ein Bouncer durch, der AS-Entscheidungen liest. Solange die Local API nicht erreichbar ist, versucht OneUptime es weiter, und die Banns, die CrowdSec schon hält, bleiben in Kraft.
:::

:::details Letzter Fehler eines Feeds mit CrowdSec-Entscheidungen: Die Local API hat den Bouncer-API-Schlüssel abgelehnt
`HTTP 403: {"message":"access forbidden"}`: Die Local API kennt keinen Bouncer mit diesem Schlüssel. Prüfen Sie ihn mit `sudo cscli bouncers list`, legen Sie einen mit `sudo cscli bouncers add oneuptime-threat-intel` an und speichern Sie seinen Schlüssel mit **Anmeldedaten aktualisieren** am Feed. `could not be reached` heißt, dass OneUptime die **URL der Local API** nicht erreicht: siehe [Die Entscheidungen von CrowdSec lesen](#die-entscheidungen-von-crowdsec-lesen).
:::

:::details CrowdSec sendet seine Warnungen, aber keine wird gespeichert
OneUptime speichert, was CrowdSec sendet, noch innerhalb der Anfrage, die es bringt, gleich ob Hintergrund-Worker laufen: Später wird nichts gespeichert. Kann eine Warnung nicht gespeichert werden, antwortet OneUptime mit `503` und `Retry-After`, und **Verbindung testen** zeigt eine fehlgeschlagene Prüfung **Security event storage**. Prüfen Sie bei einer selbst gehosteten Installation, ob ClickHouse läuft und die App es erreicht.
:::

## Nächste Schritte

:::cards
- [Sicherheitsereignisse](/docs/telemetry/security-events): Durchsuchen, verknüpfen und alarmieren Sie zu dem, was CrowdSec sendet.
- [Sicherheitsfälle](/docs/telemetry/security-cases): Bearbeiten Sie die Fälle, die die Erkennungen von CrowdSec eröffnen, und sperren Sie aus ihnen heraus.
- [Threat Intelligence](/docs/telemetry/threat-intelligence): Gleichen Sie Ihre Ereignisse mit den Entscheidungen und Sperrlisten von CrowdSec ab.
- [Integrationsübersicht](/docs/integrations/index): Die anderen Tools, die Sie verbinden können.
:::

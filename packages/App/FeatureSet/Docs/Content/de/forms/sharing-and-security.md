# Teilen & Sicherheit

Ein Formular steht allen offen, die seinen Link haben, und jede Einreichung kann Ihr Bereitschaftsteam alarmieren oder ein Wartungsfenster in Ihren Kalender setzen. Diese Seite behandelt die Seite **Teilen** des Formulars — den Link, das Ausschalten des Formulars, die Nachricht nach dem Einreichen und die IP-Zulassungsliste — und jede weitere Prüfung, die eine Anfrage unterwegs besteht. Außerdem behandelt sie, wie Sie das Formular unter Ihrer eigenen Domain ausliefern.

:::cards
- [Den Link teilen](#den-link-teilen): Kopieren, öffnen und zurücksetzen, wenn er sich zu weit verbreitet.
- [Ein Link für jede Vorlage](#ein-link-für-jede-vorlage): Ein Lesezeichen pro Fall, ein Formular dahinter.
- [Nur angemeldete Personen](#nur-angemeldete-personen): Laden Sie die Personen ein, die das Formular öffnen dürfen, oder lassen Sie Ihr Single Sign-On sie anmelden.
- [Eigene Domains](#eigene-domains): Das Formular unter Ihrer eigenen Domain ausliefern, mit kostenlosem Zertifikat.
- [Was ein Formular schützt](#was-ein-formular-schützt): Jede Prüfung, die eine Anfrage besteht, in Reihenfolge.
- [Fehlerbehebung](#fehlerbehebung): Was jede Meldung auf der Formularseite bedeutet und was zu tun ist.
:::

## Die Seite Teilen

| Karte | Was sie enthält |
| --- | --- |
| **Status** | **Nimmt Einreichungen an** — ob der Link des Formulars funktioniert. |
| **Link zum Teilen** | Jede Adresse, unter der das Formular erreichbar ist, jeweils mit **Link kopieren**, und **Link zurücksetzen**. |
| **Wer dieses Formular öffnen kann** | **Nur angemeldete Personen** — ob nur die Personen, die Sie wählen, das Formular öffnen können, sobald sie sich anmelden. |
| **Nach dem Absenden** | Die **Dankesnachricht**, die Leute nach dem Einreichen sehen, unter der Nummer dessen, was das Formular erstellt hat. |
| **Weitere Einstellungen** | Die **IP-Zulassungsliste**, eingeklappt, bis Sie sie öffnen. |

## Den Link teilen

Die Karte **Link zum Teilen** listet jede Adresse, unter der das Formular erreichbar ist: zuerst seine [eigenen Domains](#eigene-domains), dann seinen Link auf OneUptime, etwa `https://oneuptime.com/accounts/form/<share-key>`:

- Jede Adresse öffnet das Formular in einem neuen Tab, so wie Leute es sehen, und **Link kopieren** daneben kopiert sie.
- Eine eigene Domain, die noch nicht live ist, ist mit **Noch nicht live** markiert, samt Grund. Ohne eigene Domain bietet eine Zeile unter dem Link **Benutzerdefinierte Domain hinzufügen** an.
- **Link zurücksetzen** gibt dem Formular nach Ihrer Bestätigung einen neuen Link. Der alte Link funktioniert sofort nicht mehr und zeigt die Nicht-verfügbar-Meldung, daher brauchen alle, mit denen Sie ihn geteilt haben, den neuen. Nutzen Sie es, wenn sich ein Link weiter verbreitet hat, als er sollte. Die eigenen Domains des Formulars nennen keinen Schlüssel und funktionieren weiter.

Alle mit dem Link können das Formular öffnen und einreichen, ohne OneUptime-Konto und ohne Anmeldung. Angemeldet zu sein ändert nichts: OneUptime weiß, wer eingereicht hat, nur aus dem Namen und der E-Mail, die ins Formular getippt wurden. Behandeln Sie den Link also wie eine Telefonnummer Ihres Bereitschaftsteams. Teilen Sie ihn dort, wo die Leute, die ihn nutzen sollen, ihn finden — eine Intranetseite, ein Support-Runbook, eine angeheftete Chatnachricht — und nicht auf einer öffentlichen Website, außer Sie möchten Einreichungen von allen.

Damit nur die Personen, die Sie wählen, das Formular öffnen und einreichen, schalten Sie **Nur angemeldete Personen** ein — siehe [Nur angemeldete Personen](#nur-angemeldete-personen).

Der Link trägt einen eigenen zufälligen Schlüssel, nicht die ID des Formulars. Auf einer selbst gehosteten Installation wird er von Ihrem eigenen OneUptime-Host ausgeliefert und funktioniert nur unter der Adresse, die `HTTP_PROTOCOL` und `HOST` festlegen: Unter einem anderen Namen des Servers oder unter seiner IP-Adresse geöffnet, werden die Anfragen des Formulars abgelehnt, als kämen sie von einer anderen Website.

Links auf die alten Vorfallsformulare, `/accounts/incident-form/<share-key>`, öffnen dasselbe Formular unter seiner neuen Adresse.

### Ein Link für jede Vorlage

Jede der [Vorlagen](/docs/forms/building#vorlagen) des Formulars hat einen eigenen Link: den Link des Formulars mit `?template=` und der ID der Vorlage, etwa `https://oneuptime.com/accounts/form/<share-key>?template=<template-id>`. **Link kopieren** auf der Seite **Vorlagen** des Formulars kopiert ihn. Er öffnet das Formular mit dieser Vorlage ausgefüllt, sodass ein Team einen Link pro Fall als Lesezeichen speichern kann, während Sie ein einziges Formular pflegen. Wählt die einreichende Person eine andere Vorlage, folgt die Adresse in ihrem Browser, sodass der Link, den sie kopiert, das Formular so ist, wie sie es sieht. Auf einer [eigenen Domain](#eigene-domains) ist der Link einer Vorlage die Domain mit demselben `?template=`, etwa `https://report.acme.com/?template=<template-id>`, und **Link zurücksetzen** lässt ihn weiter funktionieren.

Der Link einer Vorlage ist der Link des Formulars: Er funktioniert, solange das Formular **Nimmt Einreichungen an** ist, und **Link zurücksetzen** zieht ihn mit den übrigen zurück. Ein Link, der eine gelöschte Vorlage nennt, öffnet das Formular, als nenne er keine — mit der Standardvorlage, falls es eine gibt.

### Ein Formular ausschalten

Um keine Einreichungen mehr anzunehmen, ohne das Formular zu löschen, schalten Sie **Nimmt Einreichungen an** aus. Der Link zeigt dann "Dieses Formular ist nicht verfügbar. Möglicherweise wurde es deaktiviert, oder der Link ist nicht mehr aktuell.", und die Karte **Link zum Teilen** erinnert Sie daran, dass das Formular ausgeschaltet ist. Schalten Sie es wieder ein, und derselbe Link funktioniert wieder. Die eigenen Domains des Formulars zeigen dieselbe Meldung, solange es ausgeschaltet ist. Die Anfragen, die es schon angenommen hat, bleiben für [die Personen, die ihnen folgen](/docs/forms/follow-ups), offen.

### Die Dankesnachricht

Nach einer Einreichung sagt die Seite "Vielen Dank – Ihre Antwort wurde übermittelt." und nennt die Nummer dessen, was erstellt wurde, dann Ihre **Dankesnachricht**, in Markdown. Sagen Sie damit, was als Nächstes passiert und wohin man sich wendet, wenn etwas dringend ist. Ohne sie zeigt die Seite nur die Standardnachricht.

Ein Bild in der Beschreibung oder der Dankesnachricht des Formulars wird allen gezeigt, die den Link öffnen, solange das Formular **Nimmt Einreichungen an** ist. Schalten Sie das Formular aus oder nehmen Sie das Bild heraus, und das Bild ist wieder privat, außer etwas anderes, das alle sehen, enthält es noch.

## Nur angemeldete Personen

Schalten Sie **Nur angemeldete Personen** unter **Wer dieses Formular öffnen kann** auf der Seite **Teilen** des Formulars ein, damit nur die Personen, die Sie wählen, das Formular öffnen und einreichen. Beim Einschalten werden Sie um eine Bestätigung gebeten. Von da an trifft jeder Besucher zuerst auf eine Anmeldeseite, am Link des Formulars und auf jeder eigenen Domain. Sie zeigt den Namen des Formulars und sonst nichts: nicht seine Fragen, seine Vorlagen oder sein Logo und nicht, wer sich anmelden darf. Nach der Anmeldung zeigt das Formular, wer angemeldet ist, mit **Abmelden** daneben.

Öffnen Sie **Private Benutzer** im Seitenmenü des Formulars, um die Personen, die sich anmelden dürfen, per E-Mail hinzuzufügen. Jede erhält eine Einladung per E-Mail, deren Link sie ein Passwort wählen lässt. Der Link funktioniert 24 Stunden, und **Passwort vergessen?** auf der Anmeldeseite sendet einen neuen. Die Tabelle zeigt, wer **Registriert** ist, wessen Einladung **Einladung gesendet** ist und wann jede Person **Zuletzt angemeldet** war. Wer entfernt wird oder ein neues Passwort bekommt, wird bei der nächsten Anfrage überall abgemeldet.

Öffnen Sie **Single Sign-On**, damit Ihr Identitätsanbieter Personen anmeldet, mit SAML oder OpenID Connect. Jeder Anbieter zeigt die Werte, die Sie in Ihren Identitätsanbieter einfügen. Wen Ihr Identitätsanbieter einlässt, wird bei der ersten Anmeldung ein privater Benutzer. Wird ein Anbieter ausgeschaltet oder gelöscht, werden alle abgemeldet, die er angemeldet hat. **SSO für die Anmeldung erzwingen** schaltet die Anmeldung mit Passwort aus: Alle melden sich dann mit Single Sign-On an, und wer mit einem Passwort angemeldet ist, wird bei der nächsten Anfrage abgemeldet.

Eine Anmeldung gilt, bis sie 30 Tage lang nicht genutzt wird. Ihre Cookies werden nur mit den eigenen Anfragen des Formulars gesendet, sodass keine andere Website das Formular damit öffnen oder einreichen oder jemanden abmelden kann. Anmeldeversuche sind für jede Adresse und jedes Konto begrenzt, und die Anmeldeseite und die Seite für vergessene Passwörter antworten gleich, ob sich eine Adresse anmelden darf oder nicht.

Eine Einreichung nennt nur den Namen und die E-Mail-Adresse, die in das Formular eingegeben wurden, wie bei jedem anderen Formular, nicht den privaten Benutzer, der sie gesendet hat. Ein Bild in der Beschreibung oder der Dankesnachricht des Formulars bleibt unter seiner nicht erratbaren Adresse öffentlich, solange das Formular Einreichungen annimmt, wie auf einer Statusseite, die ihre Besucher zur Anmeldung auffordert: So laden die Browser der privaten Benutzer es.

In OneUptime Cloud brauchen Single Sign-On und **SSO für die Anmeldung erzwingen** den Tarif **Scale**. Über die API sind private Benutzer und Single-Sign-On-Anbieter eigene Datensätze: `/form-private-user`, `/form-sso` und `/form-oidc`, jeder mit nach ihm benannten Berechtigungen.

## Eigene Domains

Standardmäßig wird ein Formular unter seinem Link ausgeliefert, auf der eigenen Adresse von OneUptime. Um es unter einer eigenen Domain wie `report.acme.com` auszuliefern, öffnen Sie die Seite **Benutzerdefinierte Domains** des Formulars, direkt nach **Teilen** in seinem Seitenmenü. Sie funktioniert wie die [eigenen Domains einer Statusseite](/docs/status-pages/branding-and-domains#eigene-domains).

Das Formular auf Ihre eigene Domain zu bringen dauert drei Schritte, und nur die ersten beiden sind Ihre:

1. **Die Domain hinzufügen**: Geben Sie die Adresse ein, die Leute öffnen werden, etwa `report.acme.com`.
2. **Ihre DNS-Einträge hinzufügen** bei Ihrem DNS-Anbieter. Der Dialog **DNS-Einrichtung** zeigt sie: einen CNAME-Eintrag für die Adresse und, wenn das Projekt eine Domain zum ersten Mal verwendet, einen TXT-Eintrag, der zeigt, dass die Domain dem Projekt gehört.
3. **Das kostenlose SSL-Zertifikat wird automatisch ausgestellt**, sobald der Eintrag gefunden ist. Es gibt keine Schaltfläche dafür.

Sobald die Domain live ist, listet die Karte **Link zum Teilen** sie über dem Link des Formulars. Beide öffnen dasselbe Formular.

### Eine Domain hinzufügen

Klicken Sie auf **Benutzerdefinierte Domain hinzufügen**. Der Dialog fragt nach einer einzigen Sache:

- **Domäne**: die ganze Adresse, die Leute öffnen werden, Platzhalter `report.example.com`. Ein eingefügter Link funktioniert auch: Nur sein Hostname wird übernommen. Um die Stammdomain zu verwenden, geben Sie die Domain selbst ein.
- **Weitere Felder**: eingeklappt. Öffnen Sie es nur, um ein eigenes Zertifikat zu verwenden: Schalten Sie **Benutzerdefiniertes Zertifikat hochladen** ein und fügen Sie das **Zertifikat** und seinen **Privater Schlüssel des Zertifikats** ein. Der Schlüssel wird verschlüsselt gespeichert und nie wieder angezeigt. Ein Zertifikat und ein Schlüssel, die nicht zusammengehören, werden abgelehnt, mit dem Grund unter dem Feld, das nicht stimmt. Ebenso ein Zertifikat, das abgelaufen oder noch nicht gültig ist, und eines, dessen Namen die Domain nicht abdecken: Ein Wildcard-Zertifikat deckt die Namen eine Ebene unter seinem eigenen ab.

Klicken Sie auf **Weiter**. Hat das Projekt die Domain, auf der die Adresse liegt, unter **Projekteinstellungen** > **Erweitert** > **Domänen** verifiziert, wird die Domain hinzugefügt und ihre **DNS-Einrichtung** öffnet sich. Wenn nicht, fügt OneUptime diese Domain zum Projekt hinzu, und die **DNS-Einrichtung** öffnet sich auch mit ihrem TXT-Eintrag, sodass Sie sie direkt dort verifizieren. Name und Formular einer Domain stehen fest, sobald sie hinzugefügt ist, daher ändert **Bearbeiten** nur ihr Zertifikat: Um eines davon zu ändern, fügen Sie die neue Domain hinzu und löschen die alte. Bei einer Domain, die Ihr eigenes Zertifikat ausliefert, ist **Privater Schlüssel des Zertifikats** im Dialog **Bearbeiten** leer: Lassen Sie das Feld leer, um den gespeicherten Schlüssel zu behalten, was für ein mit demselben Schlüssel erneuertes Zertifikat genügt, oder fügen Sie einen neuen Schlüssel ein. Bei einer Domain mit dem kostenlosen Zertifikat fragt das Einschalten von **Benutzerdefiniertes Zertifikat hochladen** nach dem Schlüssel.

Eine Domain zeigt eine Statusseite, ein Dashboard oder ein Formular, daher wird ein Name abgelehnt, den eines davon schon hat, in welchem Projekt auch immer: "report.acme.com is already in use: a domain can show only one status page, dashboard or form. Choose another subdomain, or remove report.acme.com where it is used first."

### DNS-Einrichtung und Jetzt prüfen

Der Dialog **DNS-Einrichtung** zeigt jeden Eintrag, den Sie bei Ihrem DNS-Anbieter anlegen, jedes Feld mit einer Kopierschaltfläche: **Typ** `CNAME`, **Name** die vollständige Domain, die Sie hinzugefügt haben, und **Wert** der CNAME-Eintrag Ihrer Installation, nach dem TXT-Eintrag der Domain, solange das Projekt sie nicht verifiziert hat. Unter jedem Eintrag sagt **Jetzt prüfen**, was OneUptime nachgeschlagen hat und was zurückkam. Für eine Stammdomain erlauben viele DNS-Anbieter keinen CNAME-Eintrag: Verwenden Sie stattdessen den ALIAS-, ANAME- oder CNAME-Flattening-Eintrag Ihres Anbieters mit demselben Wert.

OneUptime prüft jede nicht verifizierte Domain, und wenn es den Eintrag findet, bestellt es in derselben Prüfung das kostenlose Let's-Encrypt-Zertifikat der Domain. Es prüft in der ersten Stunde nach dem Hinzufügen der Domain alle 15 Minuten, am ersten Tag stündlich, in den ersten 30 Tagen täglich und danach wöchentlich. Wenn Sie die Domain bearbeiten oder **Jetzt prüfen** keinen Eintrag findet, beginnt das von vorn. Um sofort zu prüfen, klicken Sie auf **Jetzt prüfen**. Bis eine Domain live ist, hat ihre Zeile eine Aktion **DNS-Einrichtung**, die denselben Dialog öffnet; dort bestellt **Jetzt prüfen** auch ein fehlgeschlagenes oder abgelaufenes Zertifikat neu, höchstens einmal pro Domain alle 15 Minuten. Die Verlängerung geschieht automatisch, lange bevor das Zertifikat abläuft.

Die Spalte **Status** sagt, wie weit jede Domain auf ihrem Weg zu HTTPS ist, in denselben zehn Zuständen wie die Domains einer Statusseite: siehe [Die Spalte Status der Domain lesen](/docs/status-pages/branding-and-domains#die-spalte-status-der-domain-lesen). Ist eine Bestellung fehlgeschlagen, steht der Grund in der Zeile darunter: meist ein CAA-Eintrag Ihrer Domain, der `letsencrypt.org` nicht erlaubt, oder, bei einer selbst gehosteten Installation, ein Server, den Let's Encrypt auf Port 80 nicht erreicht. Bevor eine Domain aus einem Grund, den nur Ihr Projekt beheben kann, nicht mehr über HTTPS erreichbar ist, erhalten die Projektinhaber eine E-Mail dazu, wie bei den Domains einer Statusseite.

Sobald für eine Domain ein kostenloses Zertifikat bestellt wurde, zeigt ihre Zeile **SSL neu ausstellen**, das bei Let's Encrypt vor der automatischen Verlängerung ein ganz neues Zertifikat anfordert, einmal alle 24 Stunden pro Domain. Das Formular bleibt währenddessen mit dem aktuellen Zertifikat online. Ein hochgeladenes Zertifikat verlängern Sie selbst: Bearbeiten Sie die Domain und fügen Sie das neue ein.

### Was die Domain zeigt

Eine Domain zeigt ihr Formular an ihrer Wurzel, etwa `https://report.acme.com`, und sonst nichts von OneUptime: keine Anmeldeseite und kein anderes Formular. Jede andere Adresse auf der Domain öffnet das Formular an ihrer Wurzel und behält ihre Abfrage, sodass auch der Link einer Vorlage dort funktioniert. Die Seite gehört dem Formular: sein Logo oder keines, nie das von OneUptime, sein Name als Titel des Tabs, im hellen Design und ohne die Analysen von OneUptime. Captcha, Dateien und Dankesnachricht funktionieren dort wie über den Link, und jede Prüfung unter [Was ein Formular schützt](#was-ein-formular-schützt) gilt, mit der Domain als eigener Seite des Formulars.

- **Link zurücksetzen** ändert nur den Link des Formulars auf OneUptime: Seine Domains nennen keinen Schlüssel und funktionieren daher weiter.
- **Nimmt Einreichungen an** auszuschalten schließt das Formular auch auf seinen Domains, mit der Nicht-verfügbar-Meldung.
- Das Löschen des Formulars löscht seine Domains, und **Formular duplizieren** kopiert keine davon. Eine gelöschte Domain zeigt das Formular sofort nicht mehr.

### Auf einer selbst gehosteten Installation

Formulare verwenden den CNAME-Eintrag der Statusseiten: `STATUS_PAGE_CNAME_RECORD` in `config.env` oder `statusPage.cnameRecord` im Helm-Chart. Um Formular-Domains ein eigenes Ziel zu geben, setzen Sie `FORM_CNAME_RECORD`: in `config.env` für Docker Compose oder mit dem chartweiten `extraEnv` im Helm-Chart. Ohne beides sagt die Seite **Benutzerdefinierte Domains**, dass eigene Domains nicht aktiviert sind, statt einen Eintrag zu zeigen, und OneUptime verifiziert keine Formular-Domains und bestellt keine Zertifikate für sie.

Der Server muss auf Port 80 antworten, wo Let's Encrypt jede Domain prüft. Kostenlose Zertifikate sind mit `PROVISION_SSL=true` (`ssl.provision` im Helm-Chart) eingeschaltet oder, hinter einem eigenen Proxy, mit `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true`): OneUptime erzeugt seinen Let's-Encrypt-Kontoschlüssel und bewahrt ihn auf, es sei denn, Sie setzen einen eigenen in `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` im Helm-Chart). Eine Installation ohne eine dieser Einstellungen bestellt keine Zertifikate: Die Domain eines Formulars ist live, sobald ihr Eintrag verifiziert ist, und wird mit dem HTTPS Ihres eigenen Proxys oder einem hochgeladenen Zertifikat ausgeliefert. Mit eingeschaltetem Captcha muss ein Site-Key, der die Hostnamen auflistet, auf denen er funktioniert, auch die Domains des Formulars auflisten.

### Wer Domains verwalten kann

Projektinhaber und Projektadministratoren sowie alle mit **Edit Form** können die Domains eines Formulars hinzufügen, prüfen, ihre Zertifikate neu ausstellen und sie löschen. Das können auch die Berechtigungen nur für die Domains eines Formulars, etwa **Edit Form Domain**: Die [Formulare – Übersicht](/docs/forms/index#berechtigungen) listet sie. Alle, die ein Formular lesen können, sehen seine Domains, ihren **Status** und den Eintrag in **DNS-Einrichtung**; für sie sind **Jetzt prüfen** und **SSL neu ausstellen** gesperrt und sagen, welche Berechtigung sie brauchen. Ein API-Schlüssel funktioniert genauso auf `/form-domain`: `verify-cname`, `order-ssl` und `reissue-ssl` brauchen **Edit Form Domain** oder **Edit Form**.

## Was ein Formular schützt

```mermaid title="Ein Formular öffnen und einreichen"
sequenceDiagram
    participant V as Browser der besuchenden Person
    participant O as OneUptime
    V->>O: Formular öffnen, von<br/>seiner eigenen Seite
    O-->>V: Fragen, Vorlagen und Branding
    V->>O: Die Antworten einreichen
    O->>O: Jede Prüfung unten,<br/>in Reihenfolge
    O-->>V: Die Nummer dessen,<br/>was erstellt wurde
```

Jede Anfrage besteht diese Prüfungen, in dieser Reihenfolge:

1. Die Anfrage muss von der eigenen Seite des Formulars kommen, nicht von einer anderen Website — siehe [Anfragen von anderen Websites](#anfragen-von-anderen-websites).
2. Sie muss innerhalb der Ratenbegrenzungen liegen.
3. Das Formular muss existieren, **Nimmt Einreichungen an** sein und zu einem Projekt mit einem Tarif gehören, der Formulare enthält.
4. Sie muss von einer Adresse auf der **IP-Zulassungsliste** kommen, wenn das Formular eine hat.
5. Sie muss von einem angemeldeten privaten Benutzer des Formulars kommen, wenn das Formular auf **Nur angemeldete Personen** gestellt ist — siehe [Nur angemeldete Personen](#nur-angemeldete-personen).
6. Eine Einreichung muss das Captcha bestehen, wenn die Instanz Captcha eingeschaltet hat.
7. Jede Antwort muss innerhalb der Größengrenzen liegen und zu ihrer Frage passen — siehe [Ein Formular erstellen](/docs/forms/building#größengrenzen).
8. Was die Antworten und die Einstellungen ergeben, muss erstellbar sein: Ein Vorfall oder eine Warnung braucht einen Schweregrad, ein Ereignis ein Ende nach seinem Beginn.
9. Eine Einreichung muss in das stündliche Kontingent des Formulars passen — siehe [Ratenbegrenzungen](#ratenbegrenzungen).
10. Ihre Dateien müssen in das stündliche Dateikontingent des Formulars passen, unmittelbar bevor sie gespeichert werden.

Logo und Favicon eines Formulars sind Teil des Formulars: Sie werden in der Antwort mitgesendet, die es öffnet, base64, erst wenn es die ersten fünf Prüfungen bestanden hat, und nie von einer eigenen Adresse. Niemand kann sie ohne das Formular abrufen, und keine Datei kann über ein Formular anhand ihrer ID abgerufen werden; die Dateien selbst bleiben privat. Ein Formular zeigt nur Bilder, die in seinem eigenen Projekt hochgeladen wurden: Eine Datei eines anderen Projekts wird beim Speichern des Formulars abgelehnt und nie an seine Seite gesendet.

### IP-Zulassungsliste

So beschränken Sie ein Formular auf Ihre eigenen Netze:

:::steps
1. Öffnen Sie die Seite **Teilen** des Formulars.
2. Öffnen Sie **Weitere Einstellungen** und klicken Sie auf **IP-Zulassungsliste bearbeiten**.
3. Geben Sie ein Netz pro Zeile ein und speichern Sie. Die Karte listet sie dann unter **IP-Zulassungsliste**.
:::

Jede Zeile ist eines davon:

| Eintrag | Beispiel | Hinweis |
| --- | --- | --- |
| Eine IPv4-Adresse | `203.0.113.7` | |
| Eine IPv6-Adresse | `2001:db8::7` | Passt, wie auch immer sie geschrieben ist, in Großbuchstaben oder mit ausgeschriebenen Nullen. |
| Ein IPv4- oder IPv6-Bereich in CIDR-Notation | `10.0.0.0/8`, `2001:db8::/32` | `/0`-Bereiche werden abgelehnt — lassen Sie die Liste leer, um alle Netzwerke zuzulassen. |

Eine IPv4-Adresse muss als solche geschrieben werden: In IPv6-Schreibweise, etwa `::ffff:203.0.113.7`, wird sie abgelehnt. Die Liste wird bei jedem Speichern geprüft — aus dem Dashboard, der API, Terraform oder einem Workflow —, und eine Zeile, die nie passen könnte, wird mit einer Meldung abgelehnt, die sie nennt. Lassen Sie die Liste leer, um jedes Netz zu erlauben. Sobald sie einen Eintrag hat, wird eine Anfrage abgelehnt, deren Adresse sich nicht feststellen lässt.

In OneUptime Cloud braucht das Festlegen der IP-Zulassungsliste den Tarif **Scale** — beim Anlegen eines Formulars mit einer über die API wie beim Bearbeiten —, wie die IP-Zulassungsliste eines [öffentlichen Dashboards](/docs/dashboards/sharing). Leeren funktioniert in jedem Tarif. Selbst gehostet gehört das Ändern zur Enterprise Edition: In der Community Edition gilt eine bereits gesetzte Liste weiter und kann nur entfernt werden.

### Anfragen von anderen Websites

Ein Browser sagt einem Server, welche Seite eine Anfrage gesendet hat. Lässt die Seite einer anderen Website den Browser einer besuchenden Person ein Formular öffnen oder einreichen, wird die Anfrage mit "This form can only be used from its own page." abgelehnt — bevor eine Ratenbegrenzung sie zählt, und unabhängig vom Link, sodass die Antwort nichts darüber verrät, welche Formulare existieren.

Eine Anfrage wird abgelehnt, wenn ihr Header `Sec-Fetch-Site` vorhanden ist und etwas anderes als `same-origin` oder `none` sagt, oder wenn ihr Header `Origin` vorhanden ist und nicht Ihre OneUptime-Adresse ist — `HTTP_PROTOCOL` und `HOST`, mit dem Port, wenn `HOST` einen hat. Eine Einreichung muss außerdem als JSON gesendet werden (`application/json`); eine, die als Formularfelder einer Webseite oder als reiner Text gesendet wird, wird mit "The request must be a JSON object holding the form's answers in "data"." abgelehnt. Das Lesen eines Formulars braucht außerdem den Header, den die Formularseite jeder ihrer Anfragen hinzufügt, `X-OneUptime-Form: 1`: Eine Seite kann einen Browser ohne Skript keinen Header hinzufügen lassen, und das Skript einer anderen Website, das einen hinzufügt, verrät sich durch sein `Origin`.

### Ratenbegrenzungen

Das Öffnen und das Einreichen eines Formulars sind pro Netzwerkadresse begrenzt, und das Einreichen zusätzlich pro Formular:

- **Ein Formular öffnen** — pro Formular von einer Adresse und pro Adresse über alle Formulare, mit Platz für ein ganzes Büro, das den Link gleichzeitig öffnet. Ist eines davon überschritten, zeigt die Seite "Zu viele Anfragen. Bitte versuchen Sie es später erneut." Ist die Ratenbegrenzung nicht erreichbar, öffnen sich Formulare trotzdem.
- **Einreichen, pro Adresse** — pro Formular von einer Adresse und pro Adresse über alle Formulare. Ist eines davon überschritten, sieht die einreichende Person "Zu viele Meldungen aus Ihrem Netzwerk. Bitte warten Sie einige Minuten und versuchen Sie es dann erneut." Alle hinter einer Adresse — einem Büronetz, einem VPN-Gateway — teilen sich diese Grenzen, und jede Einreichung zählt, auch eine, die danach wegen einer falschen Antwort abgelehnt wird.
- **Einreichen, pro Formular** — wie viele Datensätze ein Formular in einer Stunde erstellen darf, von allen Adressen zusammen, sodass selbst Einreichungen von vielen Adressen zugleich Sie nur begrenzt oft pro Stunde alarmieren können. Nur eine Einreichung, die jede andere Prüfung bestanden hat, zählt, unmittelbar bevor ihr Datensatz erstellt wird. Ist sie überschritten, sehen alle "Dieses Formular erhält gerade zu viele Einsendungen. Bitte versuchen Sie es später erneut.", bis das Zeitfenster vorbei ist. **Link zurücksetzen** beginnt den neuen Link mit einem frischen Kontingent.
- **Dateien, pro Formular** — wie viele Megabyte an Dateien ein Formular in einer Stunde annehmen darf, von allen Adressen zusammen. Nur die Dateien einer Einreichung, die jede andere Prüfung bestanden hat, zählen, unmittelbar bevor sie gespeichert werden. Ist die Grenze überschritten, wird eine Einreichung mit Dateien mit "Dieses Formular erhält gerade zu viele Dateien. Bitte versuchen Sie es später erneut." abgelehnt, bis das Zeitfenster vorbei ist; eine Einreichung ohne Dateien geht weiter durch.

Jede Grenze antwortet mit `429` und einem Header `Retry-After` in Sekunden, und die Seite sagt der einreichenden Person, wann sie es erneut versuchen kann. Die Zeitfenster sind fest, nicht gleitend. Jede Grenze pro Adresse zählt außerdem die Adressen eines IPv6-/64 zusammen, mit dem Zehnfachen ihres Werts. Ist die Ratenbegrenzung nicht erreichbar, werden Einreichungen abgelehnt, statt ungezählt durchgelassen zu werden: Die API antwortet mit `503`, und die einreichende Person sieht "Einsendungen können derzeit nicht angenommen werden. Bitte versuchen Sie es in einigen Minuten erneut."

Auf einer selbst gehosteten Installation ändern diese Umgebungsvariablen der OneUptime-App die Grenzen:

| Variable | Standard | Was sie festlegt |
| --- | --- | --- |
| `FORM_RATE_LIMIT_WINDOW_SECONDS` | `60` | Das Zeitfenster für das Öffnen von Formularen, in Sekunden. |
| `FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` | `120` | Wie oft eine Adresse ein Formular pro Zeitfenster öffnen darf. |
| `FORM_RATE_LIMIT_PER_IP_PER_WINDOW` | `600` | Wie oft eine Adresse Formulare pro Zeitfenster öffnen darf, über alle Formulare. |
| `FORM_SUBMIT_RATE_LIMIT_WINDOW_SECONDS` | `900` | Das Zeitfenster für die Einreichungsgrenzen pro Adresse, in Sekunden. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` | `10` | Einreichungen an ein Formular von einer Adresse pro Zeitfenster. |
| `FORM_SUBMIT_RATE_LIMIT_PER_IP_PER_WINDOW` | `30` | Einreichungen von einer Adresse pro Zeitfenster, über alle Formulare. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_WINDOW_SECONDS` | `3600` | Das Zeitfenster für die Grenze pro Formular, in Sekunden. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` | `60` | Datensätze, die ein Formular pro Zeitfenster erstellen darf, von allen Adressen zusammen. |
| `FORM_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS` | `3600` | Das Zeitfenster für die Dateigrenze pro Formular, in Sekunden. |
| `FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW` | `200` | Megabyte an Dateien, die ein Formular pro Zeitfenster annehmen darf, von allen Adressen zusammen. |

Jede Variable liest auch ihren alten Namen, mit `INCIDENT_FORM_` statt `FORM_` davor — etwa `INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` —, sodass eine Installation, die Vorfallsformulare angepasst hat, ihre Grenzen behält; der neue Name gewinnt, wenn beide gesetzt sind. Bei Docker Compose setzen Sie sie in `config.env` und führen dann `npm start` erneut aus. Die Werte des Helm-Charts reichen sie nicht weiter: Fügen Sie sie selbst der Umgebung des Containers `app` hinzu, mit `app.extraEnv` oder dem chartweiten `extraEnv`. `TRUSTED_PROXY_HOPS` entscheidet, welche Adresse die Grenzen pro Adresse zählen.

### Captcha

Hat Ihre OneUptime-Instanz hCaptcha eingeschaltet, zeigt das Formular ein Captcha, und eine Einreichung, die es nicht bestanden hat, wird abgelehnt. Es gibt keine Einstellung pro Formular. Eine selbst gehostete Installation schaltet Captcha mit `CAPTCHA_ENABLED`, `CAPTCHA_SITE_KEY` und `CAPTCHA_SECRET_KEY` ein — dieselben Einstellungen, die die Registrierung schützen. Ohne Captcha tragen die Ratenbegrenzungen und die IP-Zulassungsliste die Last.

### Malware-Prüfung

Eine selbst gehostete Installation kann jede Datei, die Personen senden, vor dem Speichern mit ClamAV auf Malware prüfen lassen: die Dateien eines Formulars und die Dateien, die Personen angemeldet oder mit einem API-Schlüssel hochladen. Setzen Sie `CLAMAV_HOST` (und `CLAMAV_PORT`, standardmäßig `3310`) auf einen ClamAV-Daemon. Mit Docker Compose starten `COMPOSE_PROFILES=clamav` und `CLAMAV_HOST=clamav` in `config.env` das mit OneUptime gelieferte ClamAV; mit Helm setzen Sie `clamav.enabled`. Eine Datei, die ClamAV beanstandet, wird mit ihrem Namen abgelehnt, und von der Einsendung wird nichts gespeichert. Solange ClamAV nicht antwortet, wird jede Datei mit "Dateien können gerade nicht auf Viren geprüft werden, deshalb wurden sie nicht angenommen. Bitte versuchen Sie es in ein paar Minuten erneut." (503) abgelehnt, sodass keine Datei ungeprüft gespeichert wird. Ohne `CLAMAV_HOST` werden Dateien wie bisher nicht geprüft.

Das mit OneUptime gelieferte ClamAV lädt seine Signaturen beim Start von `database.clamav.net` herunter und hält sie aktuell: eine Verbindung aus Ihrem Netzwerk heraus. Geben Sie in einem Netzwerk ohne Internetzugang mit `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR` bei Docker Compose) einen internen CVD-Signaturspiegel an (mit `ssl.trustedCaBundle` oder `TRUSTED_CA_CERTIFICATES_FILE` für HTTPS-Spiegel mit interner CA), setzen Sie `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) mit vorab geladenen Signaturen in `clamav.existingSignaturesPvc`, oder richten Sie `CLAMAV_HOST` (`clamav.host` im Helm-Chart) auf einen eigenen ClamAV-Daemon: siehe [Air-Gapped-Installation](/docs/installation/air-gapped#was-noch-nach-außen-verbindet).

## Fehlerbehebung

:::details Der Link sagt, das Formular sei nicht verfügbar
"Dieses Formular ist nicht verfügbar. Möglicherweise wurde es deaktiviert, oder der Link ist nicht mehr aktuell." Die Seite gibt dieselbe Antwort, was auch immer der Grund ist, sodass sie einer fremden Person nie verrät, ob ein Formular existiert:

- **Nimmt Einreichungen an** ist auf der Seite **Teilen** aus.
- Der Link wurde mit **Link zurücksetzen** ersetzt. Teilen Sie den neuen.
- Das Formular wurde gelöscht.
- In OneUptime Cloud liegt das Projekt unter dem Tarif **Growth**, oder sein Abonnement ist unbezahlt.
- Der Link wurde beim Kopieren abgeschnitten.
:::

:::details Die Domain des Formulars zeigt das Formular nicht
Öffnen Sie die Seite **Benutzerdefinierte Domains** des Formulars und lesen Sie die Spalte **Status** der Domain: Bis ihr Eintrag verifiziert und ihr Zertifikat vorhanden ist, zeigt ein Browser eine Zertifikatswarnung oder gar nichts. Eine Domain, die nicht mehr auf der Seite steht, weil sie oder ihr Formular gelöscht wurde, zeigt eine Nicht-gefunden-Seite, und eine, deren übergeordnete Domain nicht mehr verifiziert ist, die Nicht-verfügbar-Meldung. Prüfen Sie auf einer selbst gehosteten Installation, dass der Eintrag auf Ihren OneUptime-Server zeigt und dass der Server auf den Ports 80 und 443 antwortet.
:::

:::details Das Formular lässt sich nur aus einem erlaubten Netz öffnen
"Dieses Formular kann nur aus einem zugelassenen Netzwerk geöffnet werden." Die Adresse der einreichenden Person steht nicht auf der **IP-Zulassungsliste** des Formulars: Fügen Sie ihr Netz hinzu oder leeren Sie die Liste. Prüfen Sie auf einer selbst gehosteten Installation hinter einem Proxy oder Load Balancer `TRUSTED_PROXY_HOPS` — ist der Wert zu niedrig, sieht OneUptime die Adresse Ihres Proxys statt der der einreichenden Person. Die Seite sagt dasselbe, wenn das Formular unter einer anderen Adresse als der Ihres OneUptime geöffnet wurde: Öffnen Sie den Link genau so, wie die Karte **Link zum Teilen** ihn zeigt.
:::

:::details Zu viele Einreichungen
"Zu viele Meldungen aus Ihrem Netzwerk. Bitte warten Sie einige Minuten und versuchen Sie es dann erneut." Alle hinter einer Adresse teilen sich die Grenzen pro Adresse, was bei einem großen Ausfall zählt, wenn viele gleichzeitig melden. Die Seite sagt, wann es wieder geht. "Dieses Formular erhält gerade zu viele Einsendungen. Bitte versuchen Sie es später erneut." ist stattdessen das Kontingent pro Formular: Es hat nichts mit dem Netz der einreichenden Person zu tun, und Meldungen werden wieder angenommen, wenn das Zeitfenster vorbei ist. Sind die Einreichungen nicht echt, weil sich der Link weiter verbreitet hat als gedacht, stoppt **Link zurücksetzen** den alten Link sofort.
:::

:::details Einreichungen können gerade nicht angenommen werden
"Einsendungen können derzeit nicht angenommen werden. Bitte versuchen Sie es in einigen Minuten erneut." Die Ratenbegrenzung war nicht erreichbar, daher werden Einreichungen abgelehnt, statt ungezählt durchgelassen zu werden. Das Öffnen des Formulars funktioniert weiter. Prüfen Sie auf einer selbst gehosteten Installation, dass Valkey, der Cache, in dem die Ratenbegrenzung zählt, läuft und von der OneUptime-App erreichbar ist.
:::

:::details Dieses Formular kann keinen Vorfall erstellen, weil es keinen Schweregrad hat
Das Formular fragt nach keinem Schweregrad, seine Einstellungen nennen keinen — oder der genannte wurde gelöscht — und auch seine Vorfallsvorlage setzt keinen. Wählen Sie auf der Seite **Beim Absenden** des Formulars einen Schweregrad. Siehe [Kein Schweregrad, kein Vorfall](/docs/forms/on-submit#wie-aus-einer-einreichung-ein-vorfall-wird).
:::

:::details Dieses Formular kann keine Warnung erstellen, weil es keinen Schweregrad hat
Das Warnungsformular fragt nach keinem Schweregrad, und seine Einstellungen nennen keinen — oder der genannte wurde gelöscht. Wählen Sie auf der Seite **Beim Absenden** des Formulars einen Schweregrad. Siehe [Wie aus einer Einreichung eine Warnung wird](/docs/forms/on-submit#wie-aus-einer-einreichung-eine-warnung-wird).
:::

:::details Eine Einreichung wird abgelehnt
Die Meldung sagt, was nicht stimmt: Eine erforderliche Antwort fehlt oder besteht nur aus Leerzeichen, eine Antwort ist zu lang oder passt nicht zu ihrer Frage, die E-Mail-Adresse ist keine gewöhnliche Adresse, oder ein Wartungsfenster endet, bevor es beginnt. "Die Captcha-Überprüfung ist fehlgeschlagen. Bitte versuchen Sie es erneut." bedeutet, dass das Captcha nicht bestanden wurde oder abgelaufen ist: Lösen Sie es erneut. Prüfen Sie auf einer selbst gehosteten Installation, auf der jede Einreichung am Captcha scheitert, dass `CAPTCHA_SITE_KEY` und `CAPTCHA_SECRET_KEY` beide gesetzt sind.
:::

:::details Eine Frage fehlt im Formular
Der Editor markiert Fragen, die er im öffentlichen Formular weglässt — etwa ein gelöschtes benutzerdefiniertes Feld —, und **Vorschau** sagt, wenn sie eine weglässt. Siehe [Wenn der Editor eine Frage markiert](/docs/forms/building#wenn-der-editor-eine-frage-markiert). Eine Frage mit dem Abzeichen **Ausgeblendet** fehlt absichtlich: Nur Vorlagen beantworten sie. Siehe [Ausgeblendete Fragen](/docs/forms/building#ausgeblendete-fragen). Eine Frage kann auch für eine Vorlage im Formular stehen und für eine andere nicht: Jede Vorlage kann eine Frage ausblenden oder eine stellen, die das Formular ausblendet. Öffnen Sie **Bearbeiten** der Vorlage und prüfen Sie ihre **Fragen**. Siehe [Wie eine Vorlage jede Frage stellt](/docs/forms/building#wie-eine-vorlage-jede-frage-stellt).
:::

:::details Eine Vorlage füllt eine Frage nicht aus
Die Antwort einer Vorlage wird nur verwendet, solange sie noch zu ihrer Frage passt: eine Option, die die Frage noch anbietet, ein Datensatz, den das Formular noch anbietet, ein Text, der nicht zu lang ist. Bearbeiten Sie die Vorlage, beantworten Sie die Frage erneut und speichern Sie sie. Siehe [Vorlagen](/docs/forms/building#vorlagen).
:::

:::details Der Vorfall oder das Ereignis ist nicht auf der Statusseite
Das ist so gewollt: Vorfälle aus einem Formular werden verborgen gemeldet, und Wartungsereignisse bleiben verborgen, außer die Einstellungen **Veröffentlichung** des Formulars sagen etwas anderes. Siehe [Was eine Einreichung erstellt](/docs/forms/on-submit).
:::

:::details Niemand wurde alarmiert
Der Vorfall eines Formulars führt die Bereitschaftsrichtlinien aus, die seine Einstellungen nennen, oder die seiner Vorlage, wenn sie keine nennen, und was Ihre Bereitschaftsregeln hinzufügen, wie jeder andere Vorfall; die Warnung eines Formulars die Richtlinien, die seine Einstellungen nennen, und was Ihre Bereitschaftsregeln für Warnungen hinzufügen. Ohne all das wird niemand alarmiert. Eine Warnung, die in einem späteren Status beginnt, etwa **Bestätigt**, alarmiert absichtlich niemanden. Fügen Sie auf der Seite **Beim Absenden** des Formulars eine Bereitschaftsrichtlinie hinzu, oder schreiben Sie eine Bereitschaftsregel, die auf seine Vorfälle oder Warnungen zutrifft — zum Beispiel über eine Beschriftung, die das Formular immer hinzufügt.
:::

## Nächste Schritte

:::cards
- [Formulare – Übersicht](/docs/forms/index): Wofür Formulare da sind, Berechtigungen und die API.
- [Ein Formular erstellen](/docs/forms/building): Die Fragen, ausgeblendete Fragen und Vorlagen.
- [Was eine Einreichung erstellt](/docs/forms/on-submit): Der Vorfall oder das Ereignis, das jede Einreichung erstellt.
- [Eine Einreichung nachverfolgen](/docs/forms/follow-ups): Wer sendet, verfolgt die eigene Anfrage, schreibt Ihrem Team und fügt andere hinzu.
:::

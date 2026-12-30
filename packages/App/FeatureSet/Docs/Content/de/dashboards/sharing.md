# Teilen & öffentliche Dashboards

Standardmäßig ist ein Dashboard privat für Ihr Projekt: Nur Personen, die sich in Ihrem Projekt anmelden, können es sehen. Sie können es auch über einen öffentlichen Link teilen, diesen Link mit einem Passwort schützen oder seine Besucher zur Anmeldung auffordern, ihn auf bestimmte IP-Adressen beschränken und ihn unter Ihrer eigenen Domain bereitstellen. Diese Seite behandelt all das.

:::cards
- [Wer ein Dashboard sehen kann](#wer-ein-dashboard-sehen-kann): Eine Wahl aus vieren, mit dem Tarif, den jede braucht.
- [Mit einem Passwort teilen](#mit-einem-passwort-teilen): Teilen Sie den Link und dann das Passwort mit den Personen, die es sehen sollen.
- [Nur angemeldete Personen](#nur-angemeldete-personen): Laden Sie die Personen ein, die es öffnen dürfen, oder lassen Sie Ihr Single Sign-On sie anmelden.
- [IP-Zulassungsliste](#ip-zulassungsliste): Den öffentlichen Link nur für Ihr Büro oder VPN öffnen.
- [Eigene Domains](#eigene-domains): Das Dashboard unter Ihrer eigenen Domain bereitstellen, mit einem kostenlosen Zertifikat.
:::

## Was ein Besucher durchläuft

Ein Besucher, der den öffentlichen Link eines Dashboards öffnet, trifft der Reihe nach auf jede dieser Prüfungen. Projektmitglieder, die sich bei OneUptime anmelden, sehen das Dashboard im Produkt, egal was Sie hier wählen.

```mermaid title="Was ein Besucher sieht, wenn er den öffentlichen Link öffnet"
flowchart TB
    visit["Ein Besucher öffnet<br/>den öffentlichen Link"] --> shared("Ist das Dashboard<br/>öffentlich geteilt?")
    shared -->|"Nein"| missing["Eine Seite<br/>„nicht gefunden“"]
    shared -->|"Ja"| allowed("Steht seine Adresse<br/>auf der IP-Liste?")
    allowed -->|"Ja, oder<br/>keine Liste"| signin("Müssen Besucher<br/>sich anmelden?")
    allowed -->|"Nein"| denied["Eine Seite<br/>Access Denied"]
    signin -->|"Ja"| signinpage["Die Anmelde-<br/>seite"]
    signinpage --> board["Das Dashboard"]
    signin -->|"Nein"| locked("Ist ein Passwort<br/>nötig?")
    locked -->|"Ja"| prompt["Die Passwort-<br/>abfrage"]
    prompt --> board
    locked -->|"Nein"| board
```

## Wer ein Dashboard sehen kann

Öffnen Sie das Dashboard und wählen Sie **⋯ → Teilen**, oder öffnen Sie **Freigabe** im Seitenmenü des Dashboards. Die Karte **Wer dieses Dashboard sehen kann** ist eine einzige Wahl:

- **Nur Personen in diesem Projekt** (Standard): Mitglieder sehen das Dashboard, wenn sie sich bei OneUptime anmelden. Es hat keinen öffentlichen Link: Seine öffentliche Adresse zeigt dieselbe Seite „nicht gefunden“ wie eine Adresse ohne Dashboard und nichts über das Dashboard, nicht einmal seinen Namen.
- **Alle mit dem Link**: Das Dashboard ist öffentlich. Wer seinen Link hat, kann es sehen, ohne sich anzumelden.
- **Alle mit dem Link und einem Passwort**: Besucher öffnen den Link und geben dann ein Passwort ein, das Sie mit ihnen teilen. Niemand braucht ein Konto.
- **Nur angemeldete Personen**: Das Dashboard hat einen öffentlichen Link, und nur die Personen, die Sie wählen, öffnen ihn, sobald sie sich dort angemeldet haben: die privaten Benutzer, die Sie einladen, und die Personen, die Ihr Single Sign-On einlässt. Siehe [Nur angemeldete Personen](#nur-angemeldete-personen).

Die Wahl einer Option bittet um Bestätigung, sagt, was sich für Besucher ändert, und gilt dann sofort. Die Wahl von **Alle mit dem Link und einem Passwort** fragt im selben Dialog nach dem Passwort, wenn das Dashboard keines hat; solange sie gewählt ist, ersetzt **Passwort ändern** es. Solange das Dashboard öffentlich ist, stehen die Adressen, unter denen Besucher es öffnen, unter der Wahl: zuerst seine eigenen Domains, dann sein öffentlicher Link, jede mit **Link kopieren**. Eine eigene Domain, die noch nicht erreichbar ist, ist mit **Noch nicht live** markiert, mit dem Grund. Solange **Nur angemeldete Personen** gewählt ist, sind **Private Benutzer** und **Single Sign-On** darunter einen Klick entfernt.

Innerhalb des Projekts bestimmen Eigentümer und Beschriftungen, wer was sieht — siehe [Dashboard-Konfiguration & Berechtigungen](/docs/dashboards/configuration). Wer das Dashboard sehen, aber nicht bearbeiten darf, sieht die Wahl und kann den öffentlichen Link kopieren, aber nicht ändern.

In OneUptime Cloud braucht das Teilen eines Dashboards den Tarif **Growth**: In einem niedrigeren Tarif zeigen die öffentlichen Optionen den Tarif, den sie brauchen, und können nicht gewählt werden. Ein Dashboard wieder privat zu machen — **Nur Personen in diesem Projekt** — funktioniert in jedem Tarif, sodass ein Dashboard, das nach dem Ende einer Testphase oder nach einem Wechsel in einen niedrigeren Tarif öffentlich geblieben ist, immer aufhören kann, geteilt zu werden; der Dialog sagt, dass erneutes Teilen **Growth** braucht. Der Wechsel zwischen **Alle mit dem Link** und **Alle mit dem Link und einem Passwort** sowie das Ändern des Passworts funktionieren in jedem Tarif. **Nur angemeldete Personen** braucht ebenfalls **Growth**, wie seine privaten Benutzer, und sein Single Sign-On braucht **Scale**; der Wechsel weg davon funktioniert in jedem Tarif, und der Dialog sagt, dass die erneute Wahl **Growth** braucht. Ein über die API oder Terraform erstelltes Dashboard unterliegt denselben Tarifen: öffentlich erstellt braucht es **Growth**, mit einer IP-Zulassungsliste erstellt **Scale**.

Die Wahl wird in vier Spalten gespeichert, die die API und Terraform lesen und schreiben: `isPublicDashboard`, `enableMasterPassword`, `masterPassword` und `requireSignIn`. Nur ein öffentliches Dashboard hat einen öffentlichen Link, und seine Besucher werden nach dem Passwort gefragt, wann immer `enableMasterPassword` an ist. Ein öffentliches Dashboard mit `enableMasterPassword` an, aber ohne gesetztes Passwort lässt niemanden über seinen öffentlichen Link hinein: Die Seite **Freigabe** zeigt es als **Alle mit dem Link und einem Passwort**, sagt, dass noch niemand den Link öffnen kann, und bietet **Passwort festlegen** an. Die Wahl von **Nur Personen in diesem Projekt** schaltet auch `enableMasterPassword` aus und behält das Passwort, sodass erneutes Teilen mit Passwort es wiederverwenden kann. Ein öffentliches Dashboard mit `requireSignIn` an fordert seine Besucher zur Anmeldung auf und nie zum Passwort: Die Wahl von **Nur angemeldete Personen** schaltet `enableMasterPassword` aus und behält das Passwort ebenfalls.

## Öffentliche Dashboards

Ein öffentliches Dashboard:

- Öffnet sich immer zum Lesen. Besucher können es nicht bearbeiten und sehen nie seine Bearbeitungselemente.
- Enthält die Variablen, die Sie hinzugefügt haben. Besucher wählen aus denselben Auswahlen wie Ihr Team und können den Zeitbereich ändern, zoomen, die automatische Aktualisierung einschalten und in den Vollbildmodus wechseln. Es öffnet sich mit dem Standardzeitraum und der standardmäßigen automatischen Aktualisierung des Dashboards, und der Browser jedes Besuchers merkt sich seine eigene Auswahl.
- Lässt Besucher [seine Listen und Tabellen sortieren](/docs/dashboards/widgets#listen-und-tabellen-sortieren), indem sie auf einen Spaltenkopf klicken, wie Ihr Team es tut. Der Browser jedes Besuchers merkt sich seine eigene Sortierung, und OneUptime sortiert die ganze Liste selbst, immer nur nach einer der Spalten des Widgets.
- Verwendet das Branding, das Sie auf der Seite **Branding** des Dashboards festlegen: Seitentitel, Beschreibung, Logo, Design, Favicon.
- Lässt jeden Besucher mit einer Schaltfläche mit Sonne oder Mond in seiner Werkzeugleiste zwischen dem hellen und dem dunklen Dashboard wechseln; [Design](#design) erklärt, wie.
- Spricht die Sprache jedes Besuchers: die seines Browsers oder die, die er mit der Weltkugel-Schaltfläche in seiner Werkzeugleiste wählt und die sein Browser sich merkt. Ab 19.1.0 sprechen auch die Widgets sie, mit ihren Datumsangaben und Zahlen. Was Sie selbst eingegeben haben, etwa Titel, Texte und eigene Einheiten, bleibt so, wie Sie es geschrieben haben.

Behandeln Sie das Teilen eines Dashboards wie das Veröffentlichen einer Webseite. Jedes Widget darauf wird für alle mit dem Link lesbar. Sehen Sie sich an, was auf der Arbeitsfläche ist, bevor Sie es teilen.

Jedes Widget veröffentlicht nur, was es zeichnet, und nur für die Ressourcen, auf die es gerichtet wurde. Ein SLO-Widget zum Beispiel veröffentlicht die Kennzahlen dieses SLO, aber nie seine Definition — siehe [SLO](/docs/dashboards/widgets#slo). Widgets mit **Datenquelle** veröffentlichen ihre Daten, nie ihre Abfragen: Ein Widget mit **Metriken dieses Projekts (PromQL)** zeichnet, was die darin gespeicherten Abfragen liefern, ausgeführt über alle Dienste des Projekts, und ein Widget mit externer Datenquelle wird aus einem öffentlichen Dashboard ganz weggelassen statt gezeichnet. Einige weitere Widgets können ohne angemeldete Sitzung nicht angezeigt werden und sagen das an ihrer Stelle: [Auf einem öffentlichen Dashboard](/docs/dashboards/widgets#auf-einem-öffentlichen-dashboard) führt sie auf. Sie veröffentlichen nur ihren Titel, nie die Suchen und Filter, mit denen sie ihre Daten lesen. Auch Variablen veröffentlichen nur, was ihre Auswahlfelder zeigen: Die Abfrage einer älteren Abfrage-Variablen wird nie veröffentlicht.

## Mit einem Passwort teilen

Wählen Sie **Alle mit dem Link und einem Passwort** und geben Sie das Passwort im Dialog ein. Besucher sehen eine Passwortabfrage, bevor das Dashboard erscheint. Die Abfrage zeigt den Namen, den Seitentitel und das Favicon des Dashboards, im Design des Dashboards, und sonst nichts: Seine Beschreibung, sein Logo und seine Widgets erscheinen, sobald das Passwort eingegeben ist. Das Passwort wird als Hash gespeichert — niemand kann es zurücklesen. Ein neues Passwort gilt sofort; wer das alte eingegeben hat, kann das Dashboard noch bis zu 7 Tage lang ansehen.

Verwenden Sie ein Passwort, wenn:

- Sie mit einem Partner oder Kunden teilen wollen, die URL aber nicht nützlich sein soll, falls sie durchsickert.
- Das Dashboard „halböffentlich“ ist — offen genug, dass Sie nicht jeden Betrachter als Teammitglied einladen wollen, aber nicht offen genug für das offene Internet.

Für eine stärkere Absicherung (eigene Konten pro Betrachter, ein Prüfpfad, wer was angesehen hat) belassen Sie das Dashboard bei **Nur Personen in diesem Projekt** und laden Sie Betrachter stattdessen als Teammitglieder mit Leserechten ein, oder wählen Sie **Nur angemeldete Personen**.

## Nur angemeldete Personen

Wählen Sie **Nur angemeldete Personen**, damit nur die Personen, die Sie wählen, den öffentlichen Link öffnen. Jeder Besucher trifft zuerst auf eine Anmeldeseite, am öffentlichen Link und auf jeder eigenen Domain. Sie zeigt den Namen, den Seitentitel und das Favicon des Dashboards, in seinem Design, und sonst nichts: nicht seine Widgets und nicht, wer sich anmelden darf. Nach der Anmeldung zeigt das Dashboard, wer angemeldet ist, mit einer Schaltfläche zum Abmelden.

Öffnen Sie **Öffentlicher Link → Private Benutzer** im Seitenmenü des Dashboards, um die Personen, die sich anmelden dürfen, per E-Mail hinzuzufügen. Jede erhält eine Einladung per E-Mail, deren Link sie ein Passwort wählen lässt. Der Link funktioniert 24 Stunden, und der Link für vergessene Passwörter auf der Anmeldeseite sendet einen neuen. Die Tabelle zeigt, wer **Registriert** ist, wessen Einladung **Einladung gesendet** ist und wann jede Person **Zuletzt angemeldet** war. Wer entfernt wird oder ein neues Passwort bekommt, wird bei der nächsten Anfrage überall abgemeldet.

Öffnen Sie **Öffentlicher Link → Single Sign-On**, damit Ihr Identitätsanbieter Personen anmeldet, mit SAML oder OpenID Connect. Jeder Anbieter zeigt die Werte, die Sie in Ihren Identitätsanbieter einfügen. Wen Ihr Identitätsanbieter einlässt, wird bei der ersten Anmeldung ein privater Benutzer. Wird ein Anbieter ausgeschaltet oder gelöscht, werden alle abgemeldet, die er angemeldet hat. **SSO für die Anmeldung erzwingen** schaltet die Anmeldung mit Passwort aus: Alle melden sich dann mit Single Sign-On an, und wer mit einem Passwort angemeldet ist, wird bei der nächsten Anfrage abgemeldet.

Eine Anmeldung gilt, bis sie 30 Tage lang nicht genutzt wird. Ihre Cookies werden nur an die eigene Adresse des Dashboards gesendet, sodass keine andere Website das Dashboard damit lesen oder jemanden abmelden kann. Anmeldeversuche sind für jede Adresse und jedes Konto begrenzt, und die Anmeldeseite und die Seite für vergessene Passwörter antworten gleich, ob sich eine Adresse anmelden darf oder nicht.

Über die API sind private Benutzer und Single-Sign-On-Anbieter eigene Datensätze: `/dashboard-private-user`, `/dashboard-sso` und `/dashboard-oidc`, jeder mit nach ihm benannten Berechtigungen.

## IP-Zulassungsliste

Unter **Weitere Einstellungen** auf der Seite **Freigabe** beschränkt der Abschnitt **IP-Zulassungsliste** (die Spalte `ipWhitelist`) den öffentlichen Link auf die IP-Adressen oder IPv4-Bereiche, die Sie auflisten, einen pro Zeile, zum Beispiel `203.0.113.7` oder `10.0.0.0/8`. Sie gilt mit und ohne Passwort; angemeldete Projektmitglieder sind nicht betroffen. Lassen Sie sie leer, um jede Adresse zu erlauben. Sie speichert sich eigenständig, getrennt von der Wahl, und sie zu ändern braucht in OneUptime Cloud den Tarif **Scale**; sie zu leeren funktioniert in jedem Tarif. Solange eine Liste gilt, zeigt der eingeklappte Kopf von **Weitere Einstellungen** **IP-Zulassungsliste** mit der Anzahl ihrer Einträge. Selbst gehostet gehört das Ändern zur Enterprise Edition: In der Community Edition gilt eine bereits gesetzte Liste weiter und kann nur entfernt werden.

Verwenden Sie dies, wenn:

- Das Dashboard nur aus Ihrem Büro oder VPN erreichbar sein soll.
- Ein Lieferantenportal nur von dessen bekannten IPs erreichbar sein soll.
- Sie zusätzlich zu einem Passwort einen weiteren Schutz wollen.

Anfragen von jeder anderen IP werden mit einer Seite **Access Denied** abgewiesen, die nichts über das Dashboard zeigt: nicht seinen Namen, nicht sein Branding und nicht seine Passwortabfrage. Eine Zeile, die keine IP-Adresse und kein IPv4-Bereich ist, wird beim Speichern abgelehnt, weil der Server sie überspringen würde.

## Eigene Domains

Standardmäßig wird ein öffentliches Dashboard unter seinem öffentlichen Link bereitgestellt, auf der eigenen Adresse von OneUptime. Um es unter Ihrer eigenen Subdomain wie `dashboard.acme.com` bereitzustellen, öffnen Sie **Öffentlicher Link → Benutzerdefinierte Domains** im Seitenmenü des Dashboards. Es funktioniert genau wie die Seite **Benutzerdefinierte Domains** einer Statusseite.

Die Karte heißt **Benutzerdefinierte Domains** und sagt, was zu tun ist: Lassen Sie den CNAME-Eintrag jeder Domain auf den Dashboard-CNAME-Eintrag Ihrer Installation zeigen, und OneUptime stellt das SSL-Zertifikat der Domain aus und erneuert es für Sie. Die Tabelle hat zwei Spalten, **Domäne** und **Status**.

Ihr Dashboard unter Ihrer eigenen Domain bereitzustellen, braucht drei Schritte, und nur die ersten beiden sind Ihre:

1. **Die Domain hinzufügen**: Geben Sie die Adresse ein, die Leute öffnen werden, etwa `dashboard.acme.com`.
2. **Ihre DNS-Einträge hinzufügen**, bei Ihrem DNS-Anbieter. Der Dialog **DNS-Einrichtung** zeigt sie: einen CNAME-Eintrag für die Adresse und, wenn das Projekt eine Domain zum ersten Mal verwendet, einen TXT-Eintrag, der zeigt, dass die Domain dem Projekt gehört.
3. **Das kostenlose SSL-Zertifikat wird automatisch ausgestellt**, sobald der Eintrag gefunden wird. Es gibt keine Schaltfläche zu drücken.

Nach der Verifizierung ist das Dashboard sowohl unter Ihrer eigenen Domain als auch unter der ursprünglichen URL erreichbar.

### Die Domain hinzufügen

Klicken Sie auf **Benutzerdefinierte Domain hinzufügen**. Der Dialog fragt nach einer einzigen Sache:

- **Domäne**: die ganze Adresse, die Leute öffnen werden, Platzhalter `dashboard.example.com`. Ein eingefügter Link funktioniert auch: Nur sein Hostname wird übernommen. Um die Stammdomain zu verwenden, geben Sie die Domain selbst ein.
- **Weitere Felder**: eingeklappt. Solange es eingeklappt ist, sagt sein Kopf, welches Zertifikat die Domain verwenden wird: „Wir stellen ein kostenloses SSL-Zertifikat für diese Domain aus und erneuern es automatisch.“ Öffnen Sie es nur, um ein eigenes Zertifikat zu verwenden (siehe unten).

Klicken Sie auf **Weiter**. Hat das Projekt die Domain, auf der die Adresse liegt, unter **Projekteinstellungen → Erweitert → Domänen** verifiziert, wird die Domain hinzugefügt und ihre **DNS-Einrichtung** öffnet sich. Wenn nicht, fügt OneUptime diese Domain zum Projekt hinzu, und die **DNS-Einrichtung** öffnet sich auch mit ihrem TXT-Eintrag, sodass Sie sie direkt dort verifizieren. Der vollständige Name einer Domain wird beim Hinzufügen festgelegt; **Bearbeiten** ändert daher nur ihr Zertifikat. Um eine andere Adresse zu verwenden, fügen Sie diese hinzu und löschen die alte.

### DNS-Einrichtung und Jetzt prüfen

Der Dialog **DNS-Einrichtung** zeigt jeden Eintrag, den Sie bei Ihrem DNS-Anbieter hinzufügen, ein Feld pro Zeile, jedes mit einer Schaltfläche zum Kopieren: **Typ** `CNAME`, **Name** die vollständige Domain, die Sie hinzugefügt haben, und **Wert** der Dashboard-CNAME-Eintrag Ihrer Installation, nach dem TXT-Eintrag der Domain, solange das Projekt sie nicht verifiziert hat. Für eine Stammdomain, eine ohne Subdomain, fügt der Dialog einen Hinweis hinzu: Viele DNS-Anbieter erlauben dort keinen CNAME-Eintrag, verwenden Sie daher stattdessen den ALIAS-, ANAME- oder CNAME-Flattening-Eintrag Ihres Anbieters mit demselben Wert.

OneUptime prüft jede nicht verifizierte Domain, und wenn die Prüfung den Eintrag findet, bestellt sie das kostenlose Let's-Encrypt-Zertifikat der Domain in derselben Prüfung, ob Sie zurückkommen oder nicht. Es prüft in der ersten Stunde nach dem Hinzufügen der Domain alle 15 Minuten, am ersten Tag stündlich, in den ersten 30 Tagen täglich und danach wöchentlich. Wenn Sie die Domain bearbeiten oder **Jetzt prüfen** keinen Eintrag findet, beginnt das von vorn. Um sofort zu prüfen, klicken Sie auf **Jetzt prüfen**:

- **Der Eintrag ist noch nicht gefunden.** Der Dialog bleibt offen und sagt unter jedem Eintrag, was OneUptime nachgeschlagen hat und was zurückkam: nichts, ein anderer Wert oder eine Adresse, wo ein CNAME-Eintrag erwartet wurde. Ein neuer DNS-Eintrag kann eine Weile brauchen, bis er erscheint. Klicken Sie später erneut auf **Jetzt prüfen**, oder überlassen Sie es den planmäßigen Prüfungen.
- **Der Eintrag ist gefunden.** Der Dialog sagt „Ihr CNAME-Eintrag ist verifiziert.“ und was als Nächstes mit dem Zertifikat geschieht. Das kostenlose Zertifikat wird in diesem Moment bestellt und ist meist innerhalb von 15 Minuten aktiv.

Bis eine Domain verifiziert ist und ihr Zertifikat bereitsteht, hat ihre Zeile eine Aktion **DNS-Einrichtung**, die denselben Dialog öffnet. Bei einer verifizierten Domain, deren Zertifikatsbestellung immer wieder fehlschlägt oder deren Zertifikat abgelaufen ist, bestellt **Jetzt prüfen** dort erneut und zeigt, warum die letzte Bestellung fehlgeschlagen ist. Es bestellt höchstens einmal pro Domain alle 15 Minuten; dazwischen versucht OneUptime es von selbst weiter und wartet nach jedem Fehlschlag in Folge etwas länger. Die Erneuerung erfolgt automatisch, lange bevor das Zertifikat abläuft, und eine fehlgeschlagene DNS-Prüfung entfernt nie ein Zertifikat, das noch gültig ist.

### Die Spalte Status lesen

Die Spalte **Status** sagt, wo jede Domain auf ihrem Weg zu HTTPS steht, in einem von zehn Zuständen, genau wie bei Statusseiten. Ist eine Bestellung fehlgeschlagen, steht der Grund in der Zeile darunter. Bevor eine Domain aus einem Grund, den nur Ihr Projekt beheben kann, nicht mehr über HTTPS erreichbar ist, erhalten die Projektinhaber eine E-Mail dazu, wie bei den Domains einer Statusseite.

| Was die Spalte Status sagt | Was es bedeutet |
| --- | --- |
| Warten auf DNS: Fügen Sie den CNAME-Eintrag hinzu. | Der CNAME-Eintrag ist noch nicht gefunden. Öffnen Sie **DNS-Einrichtung** für den Eintrag, fügen Sie ihn bei Ihrem DNS-Anbieter hinzu und klicken Sie dann auf **Jetzt prüfen** oder warten Sie auf die nächste planmäßige Prüfung. |
| Kostenloses Zertifikat wird ausgestellt, meist innerhalb von 15 Minuten. | Der Eintrag ist verifiziert, und das Zertifikat wird bestellt oder geschrieben. Nichts zu tun. |
| Kostenloses Zertifikat konnte noch nicht ausgestellt werden. Wir versuchen es weiter. | Der Eintrag ist verifiziert, aber die Bestellung seines Zertifikats ist fehlgeschlagen, aus dem Grund in der Zeile darunter. Beheben Sie die Ursache, öffnen Sie dann **DNS-Einrichtung** und klicken Sie auf **Jetzt prüfen**, um sofort erneut zu bestellen. |
| Zertifikat abgelaufen. Wir versuchen weiter, es zu erneuern. | Das Zertifikat der Domain ist abgelaufen, weil seine Erneuerungen fehlgeschlagen sind. Öffnen Sie **DNS-Einrichtung** und klicken Sie auf **Jetzt prüfen**, um es sofort zu erneuern und den Grund zu sehen. |
| Zertifikat ausgestellt, wird automatisch erneuert. | Fertig. Die Domain liefert ihr Zertifikat über HTTPS aus, und OneUptime erneuert es. |
| Zertifikat ausgestellt, aber die Erneuerung ist fehlgeschlagen. Wir versuchen es weiter. | Die Domain liefert noch ein gültiges Zertifikat aus, aber ihre letzte Erneuerung ist fehlgeschlagen, aus dem Grund in der Zeile darunter. OneUptime versucht es lange vor dem Ablauf des Zertifikats erneut. |
| Verwendet Ihr hochgeladenes Zertifikat. | Der Eintrag ist verifiziert, und die Domain wird mit dem Zertifikat ausgeliefert, das Sie hochgeladen haben. |
| Das hochgeladene Zertifikat läuft bald ab. Laden Sie ein erneuertes hoch. | Das von Ihnen hochgeladene Zertifikat läuft innerhalb von 30 Tagen ab, an dem Datum in der Zeile darunter. Bearbeiten Sie die Domain und fügen Sie vorher sein erneuertes Zertifikat ein. Der Einrichtungsstatus des Projekts zeigt das ebenfalls an. |
| Das hochgeladene Zertifikat ist abgelaufen. Laden Sie ein erneuertes hoch. | Das von Ihnen hochgeladene Zertifikat ist an dem Datum in der Zeile darunter abgelaufen, daher lehnen Browser die Domain ab. Bearbeiten Sie die Domain und fügen Sie sein erneuertes Zertifikat ein. |
| Verifiziert. Verwendet das HTTPS Ihres eigenen Proxys. | Bei einer selbst gehosteten Installation ohne Let's-Encrypt-Kontoschlüssel ist der Eintrag verifiziert und die Domain erreichbar. Ihr HTTPS übernimmt Ihr eigener Proxy, es sei denn, Sie laden ein Zertifikat hoch. |

Schlägt eine Bestellung fehl, sind die üblichen Ursachen ein CAA-Eintrag Ihrer Domain, der `letsencrypt.org` nicht erlaubt, und bei einer selbst gehosteten Installation ein Server, den Let's Encrypt auf Port 80 nicht erreichen kann.

### Ihr eigenes Zertifikat und Neuausstellung

Um stattdessen Ihr eigenes Zertifikat zu verwenden, öffnen Sie beim Hinzufügen der Domain **Weitere Felder**, schalten **Benutzerdefiniertes Zertifikat hochladen** ein und fügen **Zertifikat** und **Privater Schlüssel des Zertifikats** ein. OneUptime liefert es innerhalb von 15 Minuten aus, statt ein Let's-Encrypt-Zertifikat zu bestellen, und es ersetzt jedes Let's-Encrypt-Zertifikat, das die Domain vorher hatte. Ein hochgeladenes Zertifikat zu erneuern, ist Ihre Sache: Bearbeiten Sie die Domain und fügen Sie das neue ein. Der Schlüssel wird verschlüsselt gespeichert und nie wieder angezeigt. Bei einer Domain, die Ihr eigenes Zertifikat ausliefert, ist **Privater Schlüssel des Zertifikats** im Dialog **Bearbeiten** leer: Lassen Sie das Feld leer, um den gespeicherten Schlüssel zu behalten, was für ein mit demselben Schlüssel erneuertes Zertifikat genügt, oder fügen Sie einen neuen Schlüssel ein. Bei einer Domain mit dem kostenlosen Zertifikat fragt das Einschalten von **Benutzerdefiniertes Zertifikat hochladen** nach dem Schlüssel. Ein Zertifikat und ein Schlüssel, die nicht zusammengehören, werden abgelehnt, mit dem Grund unter dem Feld, das nicht stimmt. Ebenso ein Zertifikat, das abgelaufen oder noch nicht gültig ist, und eines, dessen Namen die Domain nicht abdecken: Ein Wildcard-Zertifikat deckt die Namen eine Ebene unter seinem eigenen ab. Hatte die Domain vorher ein kostenloses Zertifikat, erneuert OneUptime es weiter, während Ihres in Gebrauch ist, sodass der Wechsel zurück sofort geht.

Sobald für eine Domain ein kostenloses Zertifikat bestellt wurde, zeigt ihre Zeile **SSL neu ausstellen**, das Let's Encrypt um ein brandneues Zertifikat bittet, wenn Sie eines vor der automatischen Erneuerung wollen. Jede Domain kann einmal alle 24 Stunden neu ausgestellt werden.

Bei einer selbst gehosteten Installation werden eigene Domains für Dashboards über die Umgebungsvariable `DASHBOARD_CNAME_RECORD` eingeschaltet (`dashboard.cnameRecord` im Helm-Chart), das Ziel, auf das Ihre CNAME-Einträge zeigen. Ohne sie sagen die Karte und der Dialog **DNS-Einrichtung** "Custom Domains not enabled for this OneUptime installation", statt einen Eintrag zu zeigen, und OneUptime verifiziert keine Domains und bestellt keine Zertifikate für Dashboards. Kostenlose Zertifikate sind mit `PROVISION_SSL=true` (`ssl.provision` im Helm-Chart) eingeschaltet oder, hinter einem eigenen Proxy, mit `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true`): OneUptime erzeugt seinen Let's-Encrypt-Kontoschlüssel und bewahrt ihn auf, es sei denn, Sie setzen einen eigenen in `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey`). Eine Installation ohne eine dieser Einstellungen bestellt keine Zertifikate: Eine Dashboard-Domain ist erreichbar, sobald ihr Eintrag verifiziert ist, und wird über das HTTPS Ihres eigenen Proxys oder ein Zertifikat ausgeliefert, das Sie hochladen.

### Wer prüfen und neu ausstellen darf

**Jetzt prüfen**, die Bestellung des Zertifikats einer Domain und **SSL neu ausstellen** ändern die Domain, also brauchen sie die Berechtigung, sie zu bearbeiten: **Edit Dashboard Domain** oder eine Rolle, die sie enthält (Projektinhaber, Projektadministrator, Projektmitglied, Einstellungs-Administrator oder Einstellungs-Mitglied).

Wer die Domain nur lesen darf, etwa ein Betrachter oder ein Einstellungs-Betrachter, sieht weiterhin die Spalte **Status** und den hinzuzufügenden Eintrag in **DNS-Einrichtung**. Für sie sind **Jetzt prüfen** und **SSL neu ausstellen** gesperrt und sagen, welche Berechtigung sie brauchen. OneUptime prüft jede Domain und bestellt ihr Zertifikat so oder so von selbst.

Dasselbe gilt für API-Schlüssel. Ein Schlüssel, der Dashboard-Domains nur lesen darf, kann `verify-cname`, `order-ssl` oder `reissue-ssl` auf `/dashboard-domain` nicht aufrufen. Geben Sie ihm **Read Dashboard Domain** und **Edit Dashboard Domain**, wenn er das braucht.

Eine Domain gehört jeweils zu einem Dashboard des Projekts. Sie können einem Dashboard mehr als eine eigene Domain zuordnen, wenn Sie denselben Inhalt mehreren Zielgruppen bereitstellen: ein kundennahes Dashboard unter Ihrer eigenen Marke, ein gemeinsam gebrandetes Partner-Dashboard oder eine öffentliche Statusseite mit eigener URL. Ein Name, den schon eine Statusseite oder ein Formular verwendet, in welchem Projekt auch immer, wird abgelehnt: Eine Domain zeigt eine Statusseite, ein Dashboard oder ein Formular.

## Branding

Auf der Seite **Branding** des Dashboards können Sie festlegen:

- **Seitentitel** — was im Browser-Tab und oben auf der Seite steht.
- **Seitenbeschreibung** — die Beschreibung, die Suchmaschinen und Link-Vorschauen verwenden.
- **Logo** — ein Bild im Kopf des öffentlichen Dashboards.
- **Logo für dunkles Design** — ein Logo für einen dunklen Hintergrund, das überall dort statt des Logos angezeigt wird, wo das öffentliche Dashboard dunkel ist.
- **Design** — hell, dunkel oder so, wie das Gerät jedes Besuchers eingestellt ist; siehe [Design](#design).
- **Favicon** — das kleine Symbol im Browser-Tab.

Das Logo, das Logo für dunkles Design und das Favicon sind Dateien, die im eigenen Projekt des Dashboards hochgeladen wurden, und das wird bei jedem Speichern geprüft — aus dem Dashboard, über die API, Terraform oder einen Workflow. Eine in einem anderen Projekt hochgeladene Datei wird mit den Worten abgelehnt, die eine nicht mehr vorhandene Datei bekommt: "The logo's file could not be found. Upload the logo again.", "The dark theme logo's file could not be found. Upload the dark theme logo again." oder "The favicon's file could not be found. Upload the favicon again." Das öffentliche Dashboard zeigt nur Bilder seines eigenen Projekts.

Der Seitentitel und die Beschreibung stehen für Ihr Team auch über der Werkzeugleiste des Dashboards, anstelle seines Namens und seiner Beschreibung. Die Logos, das Design und das Favicon gelten nur für das öffentliche Dashboard.

Besucher sehen das Branding erst, sobald sie das Dashboard sehen dürfen. Vor der Eingabe des Passworts zeigt ein mit Passwort geteiltes Dashboard nur seinen Seitentitel, sein Favicon und sein Design, und Suchmaschinen und Link-Vorschauen sehen seinen Seitentitel, aber nicht seine Seitenbeschreibung. Ein Dashboard mit IP-Zulassungsliste zeigt sein Branding nur den Adressen auf der Liste, und Suchmaschinen und Link-Vorschauen sehen nichts davon.

### Design

Die Karte **Design**, direkt unter dem Logo, legt fest, wie das öffentliche Dashboard für seine Besucher aussieht. Wählen Sie eine ihrer drei Möglichkeiten, und sie wird sofort gespeichert; es gibt keine Schaltfläche **Bearbeiten**.

| Auswahl | Was Besucher sehen |
| ------ | ----------------- |
| **Hell** | Das helle Dashboard, egal wie ihr Gerät eingestellt ist. Dashboards, die vor dieser Einstellung angelegt wurden, sind **Hell**, sie sehen also aus wie immer. |
| **Dunkel** | Das dunkle Dashboard, egal wie ihr Gerät eingestellt ist. |
| **Wie das Gerät des Besuchers** | Hell oder dunkel, wie ihr Gerät eingestellt ist, und das Dashboard wechselt mit dem Gerät, solange es offen ist. |

Was Sie auch wählen: Eine Schaltfläche mit Sonne oder Mond in der Werkzeugleiste des Dashboards lässt jeden Besucher zum hellen oder zum dunklen Dashboard wechseln oder zurück zu dem Design, das Sie festgelegt haben, und sein Browser merkt sich die Wahl für jedes öffentliche Dashboard unter dieser Adresse. Auf dem dunklen Dashboard wird statt des Logos das Logo für dunkles Design angezeigt; ohne eines steht das Logo auf einem hellen Hintergrund, sodass auch ein Logo für eine weiße Seite gut zu sehen bleibt.

Ein Dashboard, das ab jetzt angelegt wird, beginnt mit **Wie das Gerät des Besuchers**. Über die API und Terraform heißt das Feld `theme`, mit einem der Werte `Light`, `Dark` oder `System` (**Wie das Gerät des Besuchers**), genau so geschrieben; jeder andere Wert wird abgelehnt. Eine Terraform-Konfiguration, die kein `theme` setzt, bekommt `Light`, sodass eine Konfiguration von vor dieser Einstellung nie eine Änderung an einem Dashboard plant, das sie verwaltet.

Das Design steht im HTML des Dashboards, das Dashboard wird also von Anfang an darin gezeichnet: Ein dunkles Dashboard blitzt beim Laden nicht weiß auf, und auch seine Passwortabfrage wird darin gezeichnet. Jedes Widget folgt ihm; der eigene Code eines HTML-Widgets kann das dunkle Design gestalten, wie [HTML](/docs/dashboards/widgets#html) beschreibt. Die Seiten **Access Denied** und „nicht gefunden“ zeigen nichts von einem Dashboard, also folgen sie dem Besucher: seiner eigenen Wahl, sonst seinem Gerät.

## Einbetten

Sie können ein öffentliches Dashboard mit einem iframe in Ihre eigene Website einbetten, unter seinem öffentlichen Link oder unter einer seiner eigenen Domains:

```html title="embed.html"
<iframe
  src="https://dashboard.acme.com"
  width="100%"
  height="800"
  frameborder="0"
></iframe>
```

Ist das Dashboard mit einem Passwort geteilt, sehen Besucher die Passwortabfrage im iframe.

Um einem eingebetteten Dashboard das Aussehen Ihrer Website zu geben, hängen Sie `?theme=light` oder `?theme=dark` an seine Adresse an, wie in `https://dashboard.acme.com/?theme=dark`: Das Dashboard wird dann für alle, die diese Adresse öffnen, in diesem Design gezeichnet, unabhängig von seinem eigenen Design und der Wahl des Besuchers, und seine Werkzeugleiste hat keine Design-Schaltfläche. `?theme=system` folgt dem Gerät jedes Besuchers. Das Design bleibt über die Passwortabfrage hinweg erhalten.

## Einen Link senden

Der öffentliche Link öffnet das Dashboard mit seinen gespeicherten Standardwerten. Um einen Link zu senden, der mit einem bestimmten Wert öffnet, hängen Sie die Variable als `?var-<name>=<value>` an, wie es die Adressleiste tut, wenn ein Besucher einen Wert wählt; mehrere Werte werden durch Kommas getrennt. Um es mit einem eigenen Zeitbereich oder einer eigenen automatischen Aktualisierung zu öffnen, hängen Sie auf dieselbe Weise `range` und `refresh` an: `?range=1d&refresh=1m` öffnet es mit dem letzten Tag und aktualisiert es jede Minute, wie es ein Wandbildschirm braucht. `range` nimmt `5m`, `15m`, `30m`, `1h`, `2h`, `3h`, `1d`, `2d`, `7d`, `14d`, `1mo` oder `3mo`, und `refresh` nimmt `off`, `5s`, `10s`, `30s`, `1m`, `5m` oder `15m`. Sie haben Vorrang vor den Standardwerten des Dashboards und der eigenen Auswahl des Besuchers, und Besucher können sie trotzdem ändern. Um das Dashboard in einem Design zu öffnen, hängen Sie `theme=light`, `theme=dark` oder `theme=system` an, wie [Einbetten](#einbetten) beschreibt. Um es bei einem Widget zu öffnen, hängen Sie `widget=` mit der ID des Widgets an, seiner `componentId` im JSON des Dashboards: Das Dashboard scrollt zu diesem Widget und umrandet es einen Moment lang, über den öffentlichen Link wie in OneUptime. Ein Widget, das das Dashboard nicht mehr hat, öffnet es oben und sagt es. Die Links, die OneUptime zu einem Widget erstellt, etwa in einer Warnung, die nennt, was eine Metrik liest, enthalten es bereits.

## Nächste Schritte

:::cards
- [Dashboard-Konfiguration & Berechtigungen](/docs/dashboards/configuration): Eigentümer, Beschriftungen und wer die Freigabe ändern darf.
- [Dashboard-Variablen & Filter](/docs/dashboards/variables): Die Auswahlen, die Besucher nutzen, und Links, die eine Auswahl behalten.
- [Dashboard-Widgets](/docs/dashboards/widgets): Was jedes Widget auf einem öffentlichen Dashboard veröffentlicht.
- [Statusseiten – Übersicht](/docs/status-pages/index): Sagen Sie Kunden, ob Ihr Dienst läuft.
:::

# Ihr Konto

Über Ihr Konto kennt OneUptime Sie: die E-Mail-Adresse und das Passwort, mit denen Sie sich anmelden, Ihren Namen, Ihre Zeitzone und Ihre Sprache und das, was Ihre Anmeldung schützt. Ein Konto kann zu vielen Projekten gehören, und diese Einstellungen begleiten Sie in jedes davon. Wie OneUptime Sie erreicht und wann es Sie alarmiert, legen Sie in jedem Projekt unter **Benutzereinstellungen** fest.

```mermaid title="Was zu Ihrem Konto gehört und was jedes Projekt für Sie speichert"
flowchart TB
    account["Ihr Konto:<br/>Anmeldung und Profil"] --> projectA["Projekt A"]
    account --> projectB["Projekt B"]
    projectA --> settingsA["Benutzereinstellungen in A:<br/>wie Sie alarmiert werden"]
    projectB --> settingsB["Benutzereinstellungen in B:<br/>wie Sie alarmiert werden"]
```

:::cards
- [Ihr Profil](#ihr-profil): Ihr Name, Ihre E-Mail-Adresse, Zeitzone, Sprache und Ihr Bild.
- [Sicher anmelden](#sicher-anmelden): Ihr Passwort, Anmeldelinks, Passkeys und die Zwei-Faktor-Authentifizierung.
- [Ihre Projekte](#ihre-projekte): Projekte wechseln, eines anlegen und Einladungen annehmen.
- [Benutzereinstellungen](#was-jedes-projekt-für-sie-speichert): Wie OneUptime Sie in jedem Projekt erreicht.
:::

## Das Benutzermenü

Klicken Sie oben rechts im Dashboard auf Ihr Bild.

| Eintrag | Was er tut |
| --- | --- |
| **Benutzerprofil** | Öffnet **Benutzerprofil**: Ihren Namen, Ihre E-Mail-Adresse, Zeitzone, Sprache, Ihr Bild und die Sicherheit Ihrer Anmeldung. |
| **Meine Benachrichtigungen & Bereitschaft** | Öffnet **Benutzereinstellungen** für das aktuelle Projekt: wie OneUptime Sie erreicht und wann Sie alarmiert werden. |
| **Admin-Dashboard** | Öffnet das Admin-Dashboard. Nur Master-Admins einer selbst gehosteten Installation sehen ihn. |
| **Design** | Legt das Design des Dashboards fest: **Hell**, **Dunkel** oder **System**, das hell oder dunkel ist, je nachdem, wie Ihr Gerät eingestellt ist. |
| **Abmelden** | Meldet Sie ab, sofort auf jedem OneUptime-Server. Wo Ihr Administrator es eingerichtet hat, meldet es Sie auch bei Ihrem Identitätsanbieter ab. |

**Benutzerprofil** hat ein eigenes Seitenmenü. **Grundlegend** enthält **Übersicht** und **Profilbild**. **Sicherheit** und **Gefahrenzone** sind zugeklappt: Klicken Sie auf den Titel eines Abschnitts, um ihn zu öffnen.

## Ihr Profil

:::steps
### Ihr Profil öffnen

Klicken Sie oben rechts auf Ihr Bild und wählen Sie **Benutzerprofil**. Die Seite **Übersicht** öffnet sich mit der Karte **Grundinformationen**: Ihrem Namen, Ihrer E-Mail-Adresse, Ihrer Zeitzone und Ihrer Sprache.

### Ihre Angaben bearbeiten

Klicken Sie auf **Benutzer bearbeiten** und ändern Sie, was Sie brauchen:

- **E-Mail**: die Adresse, mit der Sie sich anmelden. Wenn Sie sie ändern, sendet OneUptime einen Link an die neue Adresse, und Ihre Adresse ändert sich, sobald Sie ihn in einem Browser öffnen, in dem Sie angemeldet sind. Bis dahin melden Sie sich mit der bisherigen an, und **Änderung abbrechen** beendet die Änderung. Die eigene Adresse eines Master-Admins ändert sich sofort. Läuft der Link ab, sendet **Link erneut senden** einen neuen. Sobald sich Ihre Adresse ändert, sendet OneUptime eine E-Mail an die bisherige Adresse.
- **Vollständiger Name**: der Name, den Ihr Team überall in OneUptime sieht.
- **Zeitzone**: die Zeitzone, in der das Dashboard Zeiten anzeigt und liest, und die für die Zeiten in Benachrichtigungen an Sie verwendet wird.
- **Zeitformat**: **12 Stunden** (5:14 PM) oder **24 Stunden** (17:14), für jede Zeit, die das Dashboard anzeigt, auch in seinen Diagrammen, und für die Zeiten in Benachrichtigungen an Sie. **Automatisch (aus Ihrem Browser)**, die Voreinstellung, folgt im Dashboard Ihrem Browser, und Benachrichtigungen verwenden dann das 12-Stunden-Format, außer den beiden, die ihre Zeiten schon immer im 24-Stunden-Format geschrieben haben: der Erinnerung an eine Bereitschaftsschicht und der Benachrichtigung, dass ein Schritt eines Sicherheitsfalls nicht mehr hält.
- **Sprache**: die Sprache des Dashboards in jedem Browser, in dem Sie sich anmelden, und Ihrer Bereitschaftsalarme. Ohne Auswahl sind Ihre Alarme auf Englisch, und das Dashboard folgt Ihrem Browser.

Klicken Sie auf **Änderungen speichern**.

### Ein Bild hinzufügen

Wählen Sie **Profilbild**, klicken Sie auf **Profilbild aktualisieren** und laden Sie ein Bild hoch. Es erscheint in Ihrem Benutzermenü und neben Ihrem Namen in Personenlisten.
:::

> [!NOTE]
> Wenn Sie sich zum ersten Mal in einem Browser anmelden, speichert OneUptime die Zeitzone dieses Browsers in Ihrem Profil. Melden Sie sich später dort an, wo der Browser eine andere Zeitzone hat, fragt das Dashboard, ob es die **Zeitzone aktualisieren** soll. Schließen Sie die Frage, und für diese Zeitzone fragt es nicht erneut.

## Sicher anmelden

Klappen Sie **Sicherheit** im Seitenmenü von **Benutzerprofil** auf. Der Abschnitt hat vier Seiten.

| Seite | Wofür sie da ist |
| --- | --- |
| **Passwortverwaltung** | Ein neues Passwort festlegen. |
| **Passkeys** | Ohne Passwort anmelden, mit Fingerabdruck, Gesicht, Bildschirmsperre oder einem Sicherheitsschlüssel. |
| **Zwei-Faktor-Authentifizierung** | Nach dem Passwort oder einem per E-Mail gesendeten Link einen zweiten Schritt verlangen: einen Code aus einer App oder einen Sicherheitsschlüssel. |
| **Aktive Sitzungen** | Sehen Sie alle Browser und Geräte ein, die derzeit bei Ihrem Konto angemeldet sind, widerrufen Sie eine einzelne Sitzung oder melden Sie alle anderen Sitzungen ab. |

### Ihr Passwort ändern

:::steps
1. Öffnen Sie **Sicherheit → Passwortverwaltung**.
2. Geben Sie das neue Passwort unter **Neues Passwort** und erneut unter **Passwort bestätigen** ein. Es muss mindestens 15 Zeichen lang sein und darf nicht leicht zu erraten sein, etwa ein verbreitetes Passwort oder ein wiederholtes Muster: Ein paar Wörter, die nichts miteinander zu tun haben, eignen sich gut. Die Checkliste unter dem Feld hakt jeden Punkt ab, während Sie tippen.
3. Klicken Sie auf **Passwort aktualisieren**.
:::

Ein neues Passwort meldet jedes Gerät von Ihrem Konto ab, und jeder bereits gesendete Link zum Zurücksetzen oder Anmeldelink funktioniert nicht mehr. Es bricht auch eine Änderung Ihrer Adresse ab, deren Link noch nicht geöffnet wurde: War es Ihre Änderung, nehmen Sie sie erneut vor.

Jede Seite, auf der ein Passwort festgelegt wird, verlangt dasselbe: die Registrierung, der Link zum Zurücksetzen über **Passwort vergessen?**, diese Seite und **Passwort festlegen** eines Serveradministrators. Ein Passwort, das Sie vor dieser Regel festgelegt haben, funktioniert weiter, bis Sie es ändern.

Solange die Adresse eines neuen Kontos nicht bestätigt ist, kann sich niemand mit seinem Passwort anmelden. In dem Browser, in dem Sie sich registriert haben, bestätigt der Link in der E-Mail von OneUptime sie sofort. In jedem anderen Browser fragt die Seite nach dem Passwort, das Sie gewählt haben: Geben Sie es ein, oder klicken Sie auf **Ohne Passwort bestätigen**, dann wird es entfernt. Melden Sie sich zuerst auf einem anderen Weg an, etwa mit Google, Microsoft, SSO oder einem Anmeldelink, bestätigt das Ihre Adresse und entfernt das Passwort ebenfalls, denn jemand anderes könnte es gewählt haben. OneUptime schreibt Ihnen dann eine E-Mail, und über **Passwort vergessen?** legen Sie ein neues fest. Auf einem Server, der keine E-Mails senden kann, funktioniert das Passwort sofort. Dort wird es entfernt, wenn Sie sich zum ersten Mal mit Google, Microsoft oder dem eigenen SSO des Servers anmelden, und mit ihm die Passkeys, die Zwei-Faktor-Authentifizierung und die verbundenen MCP-Clients des Kontos. Außerdem wird das Konto überall sonst abgemeldet, und eine Seite sagt es Ihnen. Eine Anmeldung mit dem eigenen SSO eines Projekts entfernt nichts.

### Einen Passkey hinzufügen

:::steps
1. Öffnen Sie **Sicherheit → Passkeys** und klicken Sie auf **Passkey hinzufügen**.
2. Geben Sie ihm einen Namen, den Sie wiedererkennen, etwa Ihr Gerät oder Ihren Passwort-Manager, und klicken Sie auf **Passkey erstellen**.
3. Folgen Sie der Aufforderung Ihres Browsers, um den Passkey zu speichern.
:::

Wählen Sie beim nächsten Mal auf der Anmeldeseite **Weitere Anmeldemöglichkeiten** → **Mit einem Passkey anmelden**.

### Mit einem per E-Mail gesendeten Link anmelden

Sie können sich mit einem Link statt mit Ihrem Passwort anmelden. Sie müssen dafür nichts einrichten.

:::steps
1. Wählen Sie auf der Anmeldeseite **Weitere Anmeldemöglichkeiten** → **Anmeldelink per E-Mail senden**.
2. Geben Sie Ihre E-Mail-Adresse ein und klicken Sie auf **Anmeldelink senden**. Die Seite zeigt dann **Prüfen Sie Ihre E-Mails**.
3. Öffnen Sie den Link in der E-Mail und klicken Sie auf **Anmelden**.
:::

Der Link funktioniert einmal, 15 Minuten lang, und ein neuerer Link ersetzt ihn. Sie können ihn auf einem anderen Gerät öffnen und sind dann dort angemeldet. Wenn Sie die Zwei-Faktor-Authentifizierung nutzen, fragt OneUptime weiterhin nach Ihrem zweiten Schritt.

> [!NOTE]
> Master-Admins einer selbst gehosteten Installation können Anmeldelinks mit **Anmeldung mit einem per E-Mail gesendeten Link erlauben** unter **Admin Dashboard > Einstellungen > Authentifizierung** ausschalten. Bereits gesendete Links funktionieren dann nicht mehr. Solange der Server SSO verlangt, bietet die Anmeldeseite nur SSO an.

### Die Zwei-Faktor-Authentifizierung einschalten

Die Zwei-Faktor-Authentifizierung gilt, wenn Sie sich mit Ihrem Passwort oder einem per E-Mail gesendeten Link anmelden. Sie wird erst eingeschaltet, wenn Ihr zweiter Schritt funktioniert, und fragt so nie nach einem Schritt, den Sie nicht haben. Auf OneUptime Cloud fragt auch Single Sign-On danach, einmal für jeden Anbieter, der Sie anmeldet.

:::steps
### Ihren zweiten Schritt wählen

Öffnen Sie **Sicherheit → Zwei-Faktor-Authentifizierung** und klicken Sie auf **Zwei-Faktor-Authentifizierung aktivieren**. Wählen Sie **Authenticator-App** oder **Sicherheitsschlüssel** und klicken Sie auf **Weiter**.

### Ihn einrichten

Für eine Authenticator-App scannen Sie den QR-Code mit einer App wie 1Password, Google Authenticator oder Microsoft Authenticator, geben den sechsstelligen Code ein, den sie zeigt, und klicken auf **Verifizieren und abschließen**. Auf einem Smartphone tippen Sie statt zu scannen auf **Zur Authenticator-App hinzufügen**: Ihre App öffnet sich mit Ihrem Konto bereits eingetragen. Einem USB- oder NFC-Schlüssel geben Sie einen Namen und folgen der Aufforderung Ihres Browsers. Danach ist die Zwei-Faktor-Authentifizierung eingeschaltet, und die Karte zeigt **Aktiviert**. Ab Ihrer nächsten Anmeldung mit Passwort oder einem per E-Mail gesendeten Link fragt OneUptime nach Ihrem zweiten Schritt.

### Ihre Backup-Codes sichern

Wenn Sie zum ersten Mal eine App, einen Schlüssel oder einen Passkey hinzufügen, zeigt OneUptime **Ihre Backup-Codes**. Jeder Code meldet Sie einmal an, falls Sie Ihre App oder Ihren Schlüssel verlieren. Kopieren oder laden Sie sie herunter, setzen Sie den Haken, dass Sie sie gesichert haben, und klicken Sie auf **Fertig**.
:::

Haben Sie unter **Authenticator-Apps** schon eine App oder unter **Sicherheitsschlüssel** schon einen Schlüssel, fragt **Zwei-Faktor-Authentifizierung aktivieren** stattdessen nur nach einer Bestätigung. Solange sie eingeschaltet ist, lässt sich Ihre letzte App, Ihr letzter Schlüssel oder Passkey nicht entfernen: Fügen Sie zuerst einen weiteren hinzu oder schalten Sie die Zwei-Faktor-Authentifizierung aus. Zeigt die Karte **Einrichtung erforderlich**, ist die Zwei-Faktor-Authentifizierung eingeschaltet, aber noch nichts eingerichtet, oft weil ein Administrator sie verlangt hat: Klicken Sie auf **Einrichtung abschließen**, sonst werden Sie bei Ihrer nächsten Anmeldung dazu aufgefordert.

### Die Zwei-Faktor-Authentifizierung bei der Anmeldung einrichten

Verlangt ein Administrator die Zwei-Faktor-Authentifizierung und haben Sie noch nichts eingerichtet, fordert Sie Ihre nächste Anmeldung mit Passwort oder einem per E-Mail gesendeten Link auf, sie einzurichten, bevor sie Sie hineinlässt. Wählen Sie **Authenticator-App** oder **Sicherheitsschlüssel** und klicken Sie auf **Weiter**:

- **Authenticator-App**: Scannen Sie den QR-Code, geben Sie den sechsstelligen Code ein, den Ihre App zeigt, und klicken Sie auf **Bestätigen und anmelden**. Auf einem Smartphone tippen Sie statt zu scannen auf **Zur Authenticator-App hinzufügen**.
- **Sicherheitsschlüssel**: Klicken Sie auf **Sicherheitsschlüssel registrieren** und folgen Sie der Aufforderung Ihres Browsers. Berühren Sie einen USB- oder NFC-Schlüssel, oder nutzen Sie den Fingerabdruck, das Gesicht oder die Displaysperre Ihres Smartphones oder Computers.

Danach zeigt OneUptime Ihnen einmal Ihre Backup-Codes, und Sie sind angemeldet. Früher erstellte Codes funktionieren nicht mehr. **Andere Methode wählen** führt zurück zur Auswahl. Ein Browser, der keinen Sicherheitsschlüssel registrieren kann, etwa auf einer Seite ohne HTTPS, bietet nur die Authenticator-App an.

> [!TIP]
> Gehen Ihnen die Backup-Codes aus? **Codes neu erzeugen** auf derselben Seite gibt Ihnen einen neuen Satz, und die alten Codes funktionieren sofort nicht mehr.

### Wenn Ihre Organisation Ihre Anmeldung verwaltet

Auf einem Server, der Single Sign-On verlangt, melden Sie sich nur über den Identitätsanbieter Ihrer Organisation an, etwa Okta oder Microsoft Entra ID, und OneUptime richtet für Sie kein Passwort, keinen Passkey und keine Zwei-Faktor-Authentifizierung ein. Das **Benutzerprofil** hat dann keinen Abschnitt **Sicherheit**, und seine **Übersicht** nennt Ihren Anbieter unter **Single Sign-On**. Ändern Sie Ihr Passwort und Ihren zweiten Schritt bei Ihrem Identitätsanbieter. Was Sie vorher eingerichtet haben, bleibt gespeichert: Es funktioniert erst wieder, wenn der Server kein Single Sign-On mehr verlangt, es sei denn, ein Serveradministrator löscht es, und dann erhalten Sie eine E-Mail. Master-Admins behalten ihre eigenen Einstellungen unter **Sicherheit**.

Dasselbe gilt, wenn jedes Projekt, zu dem Sie gehören, Single Sign-On verlangt und **Anmeldung mit SSO verwalten** eingeschaltet hat. Ein Passwort, das Sie schon haben, meldet Sie weiterhin bei OneUptime an, aber jedes Projekt verlangt SSO, daher richtet OneUptime für Sie kein neues Passwort, keinen neuen Passkey und keinen neuen zweiten Schritt ein:

- **Ein Projekt, das das nicht tut**: Sobald Sie Mitglied eines Projekts sind oder zu einem Projekt eingeladen werden, das kein SSO verlangt oder **Anmeldung mit SSO verwalten** nicht eingeschaltet hat, kommt Ihr Abschnitt **Sicherheit** zurück. Die **Übersicht** nennt diese Projekte dann unter **Single Sign-On** als Grund dafür, dass Ihre Einstellungen bei Ihnen liegen. Verlassen Sie dieses Projekt, werden sie Ihnen wieder entzogen.
- **Projekte mit unterschiedlichen Anbietern**: Verwalten alle Ihre Projekte die Anmeldung, jedes mit seinem eigenen Identitätsanbieter, nennt die **Übersicht** jeden Anbieter.
- **Master-Admins** behalten immer ihre eigenen Einstellungen unter **Sicherheit**, mit einer Ausnahme: Wurden Sie auf einem Server, der keine E-Mails senden kann, erst nach der Registrierung zum Master-Admin gemacht, entfernt Ihre erste Anmeldung mit dem eigenen SSO des Servers, was Sie eingerichtet hatten. Legen Sie dann ein neues Passwort fest: Damit kommen Sie hinein, wenn der Anbieter nicht funktioniert.
- **Was Sie vorher eingerichtet haben**, bleibt gespeichert, außer auf einem Server, der keine E-Mails senden kann: Dort wird es bei Ihrer ersten Anmeldung mit dem eigenen SSO des Servers, Google oder Microsoft entfernt, denn jemand anderes könnte es eingerichtet haben. Ein Serveradministrator kann es löschen, ebenso ein Inhaber aller Projekte, zu denen Sie gehören; Sie erhalten eine E-Mail, wenn das geschieht.

### Bestätigen, dass Sie es sind

Manche Änderungen verlangen zuerst eine Bestätigung, dass Sie es sind, auch wenn Sie angemeldet sind, damit niemand sie in einem Browser vornehmen kann, in dem Sie angemeldet geblieben sind. OneUptime fragt, bevor Sie:

- Ihre E-Mail-Adresse oder Ihr Passwort ändern;
- einen Passkey, einen Sicherheitsschlüssel oder eine Authenticator-App hinzufügen oder entfernen;
- neue Backup-Codes erhalten, während Sie noch unbenutzte haben;
- die Zwei-Faktor-Authentifizierung ausschalten;
- Ihr Konto löschen.

Der Dialog **Bestätigen Sie, dass Sie es sind** fragt nach Ihrem Passwort und, solange die Zwei-Faktor-Authentifizierung eingeschaltet ist, nach Ihrem zweiten Schritt: einem Code aus Ihrer Authenticator-App, Ihrem Sicherheitsschlüssel oder einem Ihrer Backup-Codes. Jeder Code einer Authenticator-App funktioniert nur einmal: Haben Sie sich gerade erst mit einem angemeldet, warten Sie auf den nächsten. Mit einem Passkey klicken Sie stattdessen auf **Passkey verwenden**. Melden Sie sich nur über Single Sign-On, Google oder Microsoft an, klicken Sie auf **Erneut anmelden**: OneUptime lässt Ihren Identitätsanbieter Sie erneut anmelden und bringt Sie danach zur Seite zurück. Dann wird die Änderung ausgeführt. Wenn Sie sich nur mit Vercel anmelden, das nicht bestätigen kann, dass Sie es sind, wählen Sie stattdessen **Anders anmelden** und melden Sie sich mit einem Link an, den Sie per E-Mail erhalten.

Nachdem Sie bestätigt haben, werden Sie in diesem Browser 10 Minuten lang nicht erneut gefragt. Fünf falsche Versuche melden diesen Browser ab, sperren Ihr Konto aber nie: Melden Sie sich erneut an, und versuchen Sie es noch einmal. OneUptime schickt Ihnen eine E-Mail, wenn das passiert, und jedes Mal, wenn ein Backup-Code bestätigt, dass Sie es sind.

Auf einem selbst gehosteten Server bestätigen Master-Admins auf dieselbe Weise, dass sie es sind, bevor sie ändern, wie sich jemand anderes anmeldet, das Konto einer anderen Person löschen, jemanden zum Master-Admin machen, die Single-Sign-On-Anbieter oder die E-Mail-Einstellungen des Servers ändern, Personen ohne Einladung zu Teams hinzufügen lassen, den Einladungslink einer Person abrufen, die noch kein Passwort hat, oder einen Master-API-Schlüssel erstellen oder wieder einschalten. Der Master-API-Schlüssel kann diese Änderungen nicht vornehmen.

Eine erneute Anmeldung zählt nur, wenn Ihr Identitätsanbieter angibt, dass Sie sich angemeldet haben, nachdem OneUptime Sie zu ihm geschickt hat. Meldet der Anbieter Sie mit einer Sitzung an, die er bereits hat, ohne nach Ihrem Passwort zu fragen, bestätigt das nichts: Melden Sie sich zuerst beim Anbieter ab, und klicken Sie dann auf **Erneut anmelden**. Wo Ihr Server die Anmeldung mit einem per E-Mail gesendeten Link erlaubt, tut **Anders anmelden** stattdessen genau das. Was OneUptime von jedem Anbieter verlangt und was ein Administrator ändern kann, wenn die erneute Anmeldung nichts bestätigt:

| Anbieter | Was OneUptime verlangt | Wenn sie nichts bestätigt |
| --- | --- | --- |
| SAML | `ForceAuthn="true"` und den Zeitpunkt Ihrer Anmeldung (`AuthnInstant`) | Lassen Sie den Anbieter die Anfrage befolgen, etwa mit Honor Force Authentication in Okta. |
| OpenID Connect | `prompt=login` und `max_age=0` (Microsoft Entra ID: nur `prompt=login`) sowie den Zeitpunkt Ihrer Anmeldung (`auth_time`) | Lassen Sie den Anbieter `auth_time` senden. Fügen Sie es in Microsoft Entra ID dem ID-Token als optionalen Claim hinzu. |
| Google | Den Zeitpunkt Ihrer Anmeldung (`auth_time`). Google lässt sich nicht bitten, Sie erneut anzumelden. | Schalten Sie Session age claims für die Google-Anmelde-App des Servers ein, die veröffentlicht und verifiziert sein muss. |
| Microsoft | `prompt=login` sowie den Zeitpunkt Ihrer Anmeldung (`auth_time`) | Fügen Sie `auth_time` dem ID-Token der Microsoft-Anmelde-App des Servers als optionalen Claim hinzu. |
| Vercel | Nichts: Vercel lässt sich nicht bitten, Sie erneut anmelden zu lassen, und teilt nicht mit, wann Sie sich angemeldet haben. | Es bestätigt nie. Wählen Sie **Anders anmelden** und melden Sie sich mit einem Link an, den Sie per E-Mail erhalten, oder legen Sie mit **Passwort vergessen?** ein Passwort fest und bestätigen Sie damit. |

Was Sie in Okta, Microsoft Entra ID, Keycloak und Google Workspace einstellen, steht auf der Seite [SSO](/docs/identity/sso#erneut-anmelden-um-zu-bestätigen-dass-sie-es-sind).

## Ihre Projekte

Sie können zu beliebig vielen Projekten gehören. Die Projektauswahl oben links im Dashboard listet sie auf: Wählen Sie eines, um zu wechseln.

- **Ein Projekt anlegen**: Öffnen Sie die Projektauswahl und klicken Sie auf **Neues Projekt erstellen**. In einer selbst gehosteten Installation kann der Admin das Anlegen von Projekten auf Admins beschränken.
- **Eine Einladung annehmen**: Lädt Sie jemand ein, zeigt die Glocke oben rechts die offene Einladung und öffnet **Projekteinladungen**. Dort können Sie sie **Annehmen** oder **Ablehnen**.
- **Ein Projekt verlassen**: Bitten Sie jemanden, der die Benutzer des Projekts verwaltet, Sie mit **Aus Projekt entfernen** auf der Seite **Benutzer** zu entfernen.

## Was jedes Projekt für Sie speichert

**Benutzereinstellungen**, rechts in der Leiste unter der oberen Leiste, gehört nur Ihnen, und jedes Projekt hat seine eigenen. Öffnen Sie sie in jedem Projekt, in dem Sie Bereitschaft haben. Sie öffnen sich auf **Einrichtungs-Checkliste**, solange etwas einzurichten ist, und auf **Benachrichtigungsmethoden**, sobald nichts Wesentliches mehr fehlt.

| Seite | Wofür sie da ist | Mehr dazu |
| --- | --- | --- |
| **Einrichtungs-Checkliste** | Führt Sie durch alles Weitere und zeigt, was noch zu tun ist. | |
| **Benachrichtigungsmethoden** | Die E-Mail-Adressen, Telefonnummern, Apps und Webhooks, über die OneUptime Sie erreichen kann. Ihre Anmelde-E-Mail wird für Sie hinzugefügt. | |
| **Wie ich erreichbar bin** | Welche Methode genutzt wird, und nach wie langer Zeit, wenn eine Bereitschaftsrichtlinie Sie alarmiert. | [Eskalationsregeln](/docs/on-call/escalation-rules) |
| **Benachrichtigungseinstellungen** | Welche Neuigkeiten zu Vorfällen, Warnungen, Monitoren und mehr Sie erhalten, und auf welchem Kanal. | |
| **E-Mail-Einstellungen** | Wie viele E-Mails Sie erhalten: einzeln oder zusammengefasst. | [Benachrichtigungs-Zusammenfassung](/docs/emails/notification-rollup) |
| **Bereitschaftsprotokolle** | Jede Alarmierung an Sie und was aus ihr wurde. | |
| **Eingehende Telefonnummern** | Die Nummer, unter der eine Richtlinie für eingehende Anrufe Sie anruft. | [Richtlinie für eingehende Anrufe](/docs/on-call/incoming-call-policy) |
| **Kalender-Feed** | Ihre Bereitschaftsdienste in Google Calendar, Apple Calendar oder Outlook. | [Kalender-Feeds](/docs/on-call/calendar-feeds) |

## Sprache und Design

Ihr Design wird in Ihrem Browser gespeichert; stellen Sie es also in einem anderen Browser oder auf einem anderen Gerät erneut ein. Ihre Sprache wird in Ihrem Konto gespeichert, sobald Sie sie wählen, und jeder Browser, in dem Sie sich anmelden, startet in ihr. Beides bleibt beim Abmelden erhalten, sodass die nächste Person an einem gemeinsam genutzten Computer mit Ihren Einstellungen beginnt.

- **Sprache**: Das Dashboard startet in der Sprache Ihres Browsers. Um sie zu ändern, nutzen Sie das Sprachmenü unten auf jeder Seite. Ihre Wahl wird in Ihrem Konto gespeichert, wie **Sprache** in Ihrem Profil, und OneUptime schreibt Ihre Bereitschaftsalarme in ihr. Siehe [Die Sprache Ihrer Alarme](/docs/notifications/index#die-sprache-ihrer-alarme). Diese Dokumentation hat oben ein eigenes Sprachmenü.
- **Design**: Wählen Sie im Benutzermenü **Hell**, **Dunkel** oder **System**. **System** ist hell oder dunkel, je nachdem, wie Ihr Gerät eingestellt ist, und wechselt mit ihm; jeder Browser startet damit. Die Anmeldeseiten verwenden dasselbe Design.

## Ihr Konto löschen

Öffnen Sie **Gefahrenzone → Konto löschen**. Sie können Ihr Konto erst löschen, wenn Sie in keinem Projekt mehr sind: Die Seite listet die Projekte auf, in denen Sie noch sind. Verlassen Sie sie zuerst, klicken Sie dann auf **Konto löschen** und bestätigen Sie. Das Löschen Ihres Kontos ist endgültig und lässt sich nicht rückgängig machen. Bevor OneUptime Ihr Konto löscht, bittet es Sie zu bestätigen, dass Sie es sind.

## Fehlerbehebung

:::details Ich habe die E-Mail zur Bestätigung meiner Adresse nicht erhalten
Wenn Sie sich erneut anmelden, wird ein neuer Link gesendet: Prüfen Sie auch Ihren Spam-Ordner. Können Sie sich nicht anmelden, nutzen Sie **Passwort vergessen?** auf der Anmeldeseite. Der Link zum Zurücksetzen bestätigt Ihre Adresse ebenfalls.
:::

:::details Die Registrierung hat mir eine E-Mail geschickt, dass ich schon ein Konto habe
Diese Adresse hat bereits ein OneUptime-Konto, daher hat die Registrierung nichts angelegt und nichts geändert. Melden Sie sich damit an, oder nutzen Sie **Passwort vergessen?** auf der Anmeldeseite, wenn Sie Ihr Passwort nicht mehr wissen. Die Registrierungsseite sagt für jede Adresse dasselbe und verrät so niemandem, welche Adressen ein Konto haben.
:::

:::details Meine E-Mail-Adresse hat sich nicht geändert
Ihre Adresse ändert sich erst, wenn Sie den Link öffnen, den OneUptime an die neue Adresse gesendet hat, und nur in einem Browser, in dem Sie bei Ihrem Konto angemeldet sind. Der Link funktioniert 24 Stunden lang: Ist er abgelaufen, zeigt Ihr Profil das an, und **Link erneut senden** sendet einen neuen. Nutzt bereits ein anderes Konto diese Adresse, steht das in der E-Mail dorthin, und Ihre Adresse bleibt, wie sie ist.
:::

:::details Ich habe eine E-Mail erhalten, dass meine E-Mail-Adresse geändert wurde
OneUptime sendet eine E-Mail an die bisherige Adresse Ihres Kontos, sobald sich die Adresse ändert: wenn Sie den Link an eine neue Adresse öffnen, wenn ein Server-Administrator sie ändert oder wenn der Identitätsanbieter Ihrer Organisation sie ändert. Haben Sie die Änderung vorgenommen, ist nichts weiter zu tun. Wenn nicht, hat jemand, der sich in Ihrem Konto anmelden konnte, es auf eine eigene Adresse umgestellt: Wenden Sie sich von Ihrer bisherigen Adresse aus an Ihren Server-Administrator oder, bei OneUptime Cloud, an support@oneuptime.com, die es zurückstellen können. Die E-Mail zeigt die neue Adresse nur teilweise und enthält keinen Link zum Rückgängigmachen: Ein solcher Link würde für jeden funktionieren, der Ihr altes Postfach liest.
:::

:::details Ich habe eine E-Mail über eine neue Anmeldung erhalten
Wenn sich jemand allein mit Ihrem Passwort anmeldet, von einem Gerät oder aus einem Land, von dem aus Ihr Konto in letzter Zeit nicht genutzt wurde, schreibt Ihnen OneUptime, wann, von wo und auf welchem Gerät das war. Waren Sie es selbst, etwa mit einem neuen Telefon oder auf Reisen, ist nichts weiter zu tun. Wenn nicht, kennt jemand anderes Ihr Passwort: Setzen Sie es mit der Schaltfläche in der E-Mail zurück, das meldet alle Geräte von Ihrem Konto ab. Öffnen Sie dann **Sicherheit → Zwei-Faktor-Authentifizierung** und richten Sie einen zweiten Schritt ein, damit Ihr Passwort allein Ihr Konto nicht mehr öffnet. Zu einer Anmeldung, die mehr als Ihr Passwort brauchte, etwa einen zweiten Schritt, einen Passkey, einen Link per E-Mail oder Single Sign-On, kommt keine solche E-Mail.
:::

:::details Ich habe meine Authenticator-App verloren
Wählen Sie beim zweiten Schritt der Anmeldung **Keinen Zugriff mehr auf Ihre Authenticator-App?** und geben Sie einen Ihrer Backup-Codes ein. Öffnen Sie dann **Sicherheit → Zwei-Faktor-Authentifizierung** und fügen Sie Ihre neue App hinzu. Ohne Backup-Codes bitten Sie einen Administrator Ihrer OneUptime-Installation, die Zwei-Faktor-Authentifizierung Ihres Kontos zurückzusetzen. Sind Sie der einzige, siehe [Einen Master-Admin wieder hereinlassen](/docs/self-hosted/hardening#einen-master-admin-wieder-hereinlassen). Auf OneUptime Cloud schreiben Sie stattdessen an support@oneuptime.com oder bitten, wenn SSO Ihre Anmeldung verwaltet, einen Projektinhaber, Ihre Anmeldeeinstellungen zu löschen.
:::

:::details Die Anmeldung lässt mich warten, bevor ich einen weiteren Code eingeben kann
Nach fünf falschen Codes in Folge wartet jeder weitere Code, bevor er geprüft wird: eine Minute, dann zwei, dann vier und so weiter, bis zu einer Stunde. OneUptime zählt falsche Codes für Ihr Konto, egal wo sie eingegeben werden, schickt Ihnen eine E-Mail, wenn die Wartezeiten beginnen, und zählt neu, sobald Sie einen richtigen Code eingeben. Warten Sie und versuchen Sie es erneut, melden Sie sich mit einem Sicherheitsschlüssel an, oder wählen Sie **Keinen Zugriff mehr auf Ihre Authenticator-App?** und geben Sie einen Backup-Code ein. Wenn Sie diese Codes nicht eingegeben haben, kennt jemand Ihr Passwort, kann Ihre E-Mails lesen oder hat sich auf OneUptime Cloud über das Single Sign-On eines Projekts als Sie angemeldet, und die E-Mail von OneUptime sagt Ihnen, was davon zutrifft. Wenn jemand Ihre E-Mails lesen kann, ändern Sie zuerst das Passwort Ihres E-Mail-Kontos und entfernen Sie jede Weiterleitung, die Sie nicht selbst eingerichtet haben: Ein neues OneUptime-Passwort allein hindert diese Person nicht daran, einen weiteren Anmeldelink anzufordern. Setzen Sie danach Ihr Passwort mit **Passwort vergessen?** auf der Anmeldeseite zurück, das beendet die Wartezeit und macht jeden bereits gesendeten Anmeldelink ungültig. Auf OneUptime Cloud meldet Sie danach kein Single Sign-On eines Projekts an, bis Sie es erneut aus Ihrem Postfach bestätigen: Kam die Person auf diesem Weg, sagen Sie es auch einem Admin des Projekts.
:::

:::details Die Zeiten im Dashboard weichen um eine Stunde ab
Das Dashboard zeigt Zeiten in der **Zeitzone** aus Ihrem Profil, nicht in der Ihres Computers. Prüfen Sie sie unter **Benutzerprofil → Übersicht**.
:::

## Nächste Schritte

:::cards
- [Startseite & Tastenkürzel](/docs/introduction/home): Sich im Dashboard zurechtfinden.
- [Eskalationsregeln](/docs/on-call/escalation-rules): Wie eine Bereitschaftsrichtlinie Sie alarmiert.
- [Benutzer, Teams & Berechtigungen](/docs/permissions/index): Was bestimmt, was Sie in einem Projekt tun dürfen.
- [SSO](/docs/identity/sso): Sich über den Identitätsanbieter Ihres Unternehmens anmelden.
:::

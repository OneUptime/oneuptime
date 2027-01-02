# Personen einladen

Personen kommen per Einladung in ein Projekt. Sie laden die E-Mail-Adresse einer Person in ein Team ein, die Person nimmt an, und ab dann bestimmt ihr Team, was sie tun darf. Diese Seite zeigt, wie Sie Personen einladen, was sie sehen und wie Sie ihren Zugriff später ändern oder beenden.

:::cards
- [Jemanden einladen](#jemanden-einladen): Eine E-Mail-Adresse und ein Team.
- [Eine Einladung annehmen](#eine-einladung-annehmen): Was die eingeladene Person sieht und tut.
- [Die Teams einer Person ändern](#die-teams-einer-person-ändern): Mehr Zugriff geben, oder weniger.
- [Jemanden entfernen](#jemanden-aus-dem-projekt-entfernen): Was das Verlassen des Projekts mitnimmt.
:::

## So funktioniert eine Einladung

```mermaid title="Von der Einladung zum Mitglied"
flowchart TB
    invite["Sie laden eine E-Mail-<br/>Adresse in ein Team ein"] --> sent["Einladung gesendet:<br/>noch kein Zugriff"]
    sent --> mail["Die Person erhält<br/>eine E-Mail: Konto<br/>erstellen oder anmelden"]
    mail --> decide{"Nimmt sie<br/>an?"}
    decide -->|"Annehmen"| member["Mitglied: Die Rechte<br/>des Teams gelten"]
    decide -->|"Ablehnen"| deleted["Die Einladung<br/>wird gelöscht"]
```

- **Das Team bestimmt, was die Person tun darf.** Niemand hat eigene Berechtigungen: Eine Person darf, was die Teams erlauben, in denen sie ist. Siehe [Benutzer, Teams & Berechtigungen](/docs/permissions/index).
- **Bis zur Annahme wird nichts gewährt.** Eine offene Einladung erscheint als **Einladung gesendet** und gibt keinen Zugriff auf das Projekt. Auf einem selbst gehosteten Server kann ein Master-Admin [Personen ohne Einladung beitreten lassen](#personen-ohne-einladung-hinzufügen).
- **Eine Annahme gilt für das ganze Projekt.** Wer eine Einladung annimmt, nimmt alle anderen Einladungen in dasselbe Projekt mit an. Ein Mitglied, das Sie später einem weiteren Team hinzufügen, ist sofort darin, ohne etwas anzunehmen.

## Bevor Sie beginnen

- **Eine Rolle, die Personen einladen darf.** Projektinhaber, Projektadministrator oder eine Rolle mit der Berechtigung **Invite New Members**. Sie können Personen nur in ein Team einladen, dessen Berechtigungen Sie selbst haben, denn eine Einladung gibt ihnen den Zugriff des Teams.
- **In OneUptime Cloud, Platz in Ihrem Tarif.** Jede Person im Projekt ist ein Platz auf seiner Rechnung, ab dem Moment der Einladung. Der Free-Tarif hat Platz für eine Person. Siehe [Abrechnung & Nutzung](/docs/configuration/billing#ihr-tarif-und-ihre-plätze).
- **Keine SCIM Push Groups.** Solange Ihr Identitätsanbieter die Teams des Projekts über SCIM Push Groups verwaltet, laden Sie Personen dort ein und entfernen sie dort, nicht in OneUptime.

## Jemanden einladen

:::steps
### Benutzer öffnen

Gehen Sie zu **Produkte → Einstellungen → Benutzer**. Die Liste **Benutzer** zeigt alle Personen im Projekt, ihre Teams und ob sie beigetreten sind.

### Auf Benutzer einladen klicken

Klicken Sie auf **Benutzer einladen**. Der Dialog **Neuen Benutzer einladen** öffnet sich.

### Die E-Mail-Adresse eingeben

Geben Sie die Adresse unter **E-Mail** ein. Während Sie tippen, schlägt **E-Mail** Personen des Projekts nach Name oder Adresse vor und zeigt, wer **Eingeladen** und wer **Bereits in diesem Team** ist: Klicken Sie auf eine Person, um ihre Adresse einzutragen. Auf einem selbst gehosteten Server werden einem Master-Admin außerdem die übrigen Konten des Servers angeboten, markiert mit **Noch nicht in diesem Projekt**, und ebenso allen, die Personen einladen dürfen, sobald ein Master-Admin es im Admin Dashboard erlaubt. Für eine selbst eingegebene Adresse fragt der Dialog zusätzlich nach einem **Name**, der optional ist: Hat die Person noch kein OneUptime-Konto, wird es mit diesem Namen eingerichtet. Bis die Person annimmt, zeigt das Projekt sie unter diesem Namen oder nur mit ihrer Adresse, nie mit dem Namen oder Bild ihres eigenen Kontos. Die Einladungsformulare im Admin Dashboard schlagen Personen auf dieselbe Weise vor.

### Das Team wählen

**Team** beginnt mit dem Mitglieder-Team des Projekts: dem Team, das Projektmitglied für das ganze Projekt hat, sonst dem Team namens Members. Wählen Sie ein anderes Team, um mehr oder weniger Zugriff zu geben. **Team** bleibt leer, wenn das Projekt kein solches Team hat oder wenn Sie selbst niemanden in dieses Team einladen dürften.

### Die Einladung senden

Klicken Sie auf **Einladen**. OneUptime sendet die Einladung per E-Mail und öffnet die Seite der Person. Bis zur Annahme erscheint sie als **Einladung gesendet**.

Auf einem selbst gehosteten Server, der noch keine E-Mails senden kann, geht keine E-Mail hinaus, und die Person erscheint als **Eingeladen**. Ein Master-Admin sieht zuerst **Einladungslink selbst senden**: Kopieren Sie den Link, senden Sie ihn der Person selbst und klicken Sie dann auf **Fertig**. Alle anderen bitten den Admin des Servers, [E-Mail einzurichten](/docs/emails/smtp#das-formular-öffnen). Eine später eingerichtete E-Mail sendet die Einladungen von vorher nicht: Die Person kommt mit ihrem Einladungslink hinein oder indem sie sich mit der eingeladenen Adresse registriert.
:::

> [!TIP]
> Laden Sie Personen in das kleinste Team ein, mit dem sie ihre Arbeit erledigen können. Sie können sie später weiteren Teams hinzufügen, und jedes Team erweitert, was sie tun dürfen.

## Eine Einladung annehmen

Die Einladungs-E-Mail nennt das Projekt und wer die Person eingeladen hat. Ihre Schaltfläche heißt **Create Your Account** für jemanden ohne OneUptime-Konto und **Sign In to OneUptime** für jemanden mit Konto. Wird SSO ihre Anmeldung verwalten, weil das Projekt die Anmeldung seiner Personen mit SSO verwaltet und jedes andere Projekt, zu dem sie gehört, ebenso, oder weil der ganze Server SSO verlangt, sagt die E-Mail das stattdessen, und ihre Schaltfläche heißt **Sign In with SSO**.

**Create Your Account** öffnet die Registrierungsseite, auf der ihre Adresse und der Name, den Sie eingegeben haben, schon ausgefüllt sind, und sagt, welches Projekt sie eingeladen hat und wer. Wer sich dort registriert, tritt dem Projekt bei, ohne noch etwas annehmen zu müssen. **Sign In with SSO** öffnet dieselbe Seite, die statt eines Passworts Single Sign-On anbietet: Wer sich dort mit einem der Identitätsanbieter des Projekts anmeldet, tritt dem Projekt bei.

Auf einem selbst gehosteten Server, der noch keine E-Mails senden kann, bekommt niemand eine E-Mail: Der Einladungslink, den die Person stattdessen erhält, öffnet dieselbe Registrierungsseite, oder die Anmeldeseite für jemanden, der schon ein Konto hat.

Wer sich anmeldet oder auf anderem Weg registriert, nimmt an einer von zwei Stellen an:

| Wo die Person ist | Was sie sieht | Was sie anklickt |
| --- | --- | --- |
| Noch in keinem Projekt | Die Einladung, auf der Seite, auf der sie nach der Anmeldung landet | **Annehmen & beitreten** oder **Ablehnen** |
| Schon in einem anderen Projekt | Die offene Einladung an der Glocke oben rechts, die **Projekteinladungen** öffnet | **Annehmen** oder **Ablehnen** |

Mit der Annahme ist die Person sofort im Projekt, mit den Berechtigungen ihres Teams und der Benachrichtigungseinrichtung, mit der jedes Mitglied beginnt: siehe [Womit Sie beginnen](/docs/notifications/index#womit-sie-starten). Eine Ablehnung löscht alle Einladungen der Person zu diesem Projekt, ein späterer Beitritt braucht also eine neue.

## Personen ohne Einladung hinzufügen

Auf einem selbst gehosteten Server, den nur eine Organisation nutzt, kann ein Master-Admin alle sofort beitreten lassen: Wer einem Team hinzugefügt wird, ist in jedem Projekt gleich darin, ohne eine Einladung anzunehmen. Das ist ausgeschaltet, bis ein Master-Admin es einschaltet, und in OneUptime Cloud gibt es das nicht.

:::steps
### Die Anmeldeeinstellungen öffnen

Gehen Sie im Admin Dashboard zu **Einstellungen → Authentifizierung**.

### Die Einstellung einschalten

Schalten Sie **Personen ohne Einladung zu Teams hinzufügen** ein und klicken Sie auf **Ohne Einladung hinzufügen**. OneUptime bittet Sie vorher, [zu bestätigen, dass Sie es sind](/docs/introduction/your-account#bestätigen-dass-sie-es-sind): Kein API-Schlüssel kann die Einstellung einschalten.
:::

Von da an gilt sie für alle, die einem Team hinzugefügt werden, im Dashboard, über die API, mit Terraform oder von KI fragen:

- **Sie treten sofort bei.** Sie erscheinen als **Mitglied**, und eine E-Mail sagt ihnen, zu welchem Projekt sie hinzugefügt wurden. Wer innerhalb einer Stunde mehreren Teams eines Projekts hinzugefügt wird, bekommt eine einzige E-Mail.
- **Ein Konto brauchen sie noch nicht.** OneUptime legt für die Adresse eines an und sendet ihr den Link, um es fertig einzurichten, auch wenn die Registrierung ausgeschaltet ist. Nur wer die E-Mails dieser Adresse lesen kann, kann das Konto nutzen.
- **Alles andere gilt weiter.** Sie können Personen nur einem Team hinzufügen, dessen Berechtigungen Sie selbst haben, und ein Projekt, das SSO verlangt, verlangt es weiterhin, bevor es sie hineinlässt.
- **Früher gesendete Einladungen warten weiter.** Die Person nimmt sie an wie bisher. Sie gelten auch als angenommen, wenn Sie die Person einem weiteren Team des Projekts hinzufügen.

> [!WARNING]
> Lassen Sie es ausgeschaltet, wenn der Server mehr als eine Organisation beherbergt. Sonst könnte jeder, der Personen zu einem Team hinzufügen darf, jedes Konto auf dem Server in sein Projekt holen, ohne dessen Inhaber zu fragen. Das Projekt sieht den Namen und das Bild dieser Person, und seine Anmelderegeln, etwa dass SSO Pflicht ist, gelten für sie.

## Sehen, wer im Projekt ist

**Benutzer** hat eine Zeile pro Person:

| Spalte | Was sie zeigt |
| --- | --- |
| **Benutzer** | Name und E-Mail-Adresse. Bis die Person annimmt, der Name, den Sie für sie eingegeben haben, falls vorhanden. |
| **Teams** | Jedes Team des Projekts, in dem die Person ist oder zu dem sie eingeladen ist. |
| **Status** | **Mitglied**, sobald sie beigetreten ist, mit der Zahl der noch nicht angenommenen Einladungen in andere Teams. **Einladung gesendet** bis dahin, **E-Mail nicht gesendet**, wenn der Mail-Dienst die letzte Einladungs-E-Mail abgelehnt hat, oder **E-Mail unzustellbar**, wenn der eigene Mailserver der Person sie abgelehnt hat. Auf einem selbst gehosteten Server, der noch keine E-Mails senden kann, stattdessen **Eingeladen**: Die Einladung wird erstellt, aber keine E-Mail verschickt. |

Filtern Sie die Liste nach **Benutzer**, **Status** oder **Team**. Klicken Sie auf eine Zeile, um die Seite der Person zu öffnen:

| Seite | Wofür sie da ist |
| --- | --- |
| **Profil** | Name, E-Mail-Adresse, Bild und Benutzer-ID. |
| **Teams** | Die Teams, in denen die Person ist. Hier fügen Sie ein Team hinzu oder entfernen es. |
| **Einsatzbereitschaft**, **Benachrichtigungsmethoden**, **Wie ich erreichbar bin** | Ob die Person alarmiert werden kann, und wie. Sichtbar für Projektinhaber, Projektadministratoren, die Person selbst und alle, die die Benachrichtigungsregeln anderer lesen dürfen. Siehe [Einsatzbereitschaft & Berichte](/docs/on-call/readiness). |
| **Benutzerdefinierte Felder** | Die benutzerdefinierten Felder des Projekts für Personen, wenn es welche hat. |
| **Aus Projekt entfernen** | Die Person aus dem Projekt nehmen. |

## Die Teams einer Person ändern

:::steps
### Ihre Teams-Seite öffnen

Klicken Sie unter **Benutzer** auf die Person und dann auf **Teams**.

### Sie einem Team hinzufügen

Klicken Sie auf **Einladen**, wählen Sie das **Team** und klicken Sie im Dialog auf **Einladen**. Ein Mitglied ist sofort im neuen Team. Wer noch nicht beigetreten ist, erhält eine weitere Einladung, und die Annahme einer der beiden nimmt beide an.

Ihr Projekt sendet einer Person höchstens eine Einladung pro Stunde per E-Mail. Eine Einladung innerhalb einer Stunde nach der letzten E-Mail, in ein anderes Team oder nachdem Sie die Person entfernt haben, wird erstellt, aber bis sie eine davon annimmt oder ablehnt, wird keine zweite E-Mail verschickt. **Einladung erneut senden** im Zeilenmenü der Person unter **Benutzer** verschickt trotzdem eine.

### Sie aus einem Team nehmen

Klicken Sie in der Zeile des Teams auf **Entfernen**. Ist es das letzte Team, dem die Person beigetreten ist, nimmt das Entfernen sie aus dem Projekt, und der Dialog sagt das, bevor sich etwas ändert.
:::

Das Owners-Team behält immer mindestens ein beigetretenes Mitglied, damit ein Projekt nie seinen letzten Owner verliert.

## Jemanden aus dem Projekt entfernen

Öffnen Sie unter **Benutzer** das Zeilenmenü der Person, **⋯**, und klicken Sie auf **Aus Projekt entfernen**. Oder öffnen Sie die Person und wählen Sie **Aus Projekt entfernen** in ihrem Seitenmenü. Um mehrere Personen auf einmal zu entfernen, wählen Sie ihre Zeilen aus und löschen Sie die Auswahl: Jede wird auf dieselbe Weise entfernt.

Wenn Ihre Rolle Personen nur aus einigen Teams entfernen kann, etwa aus denen, die Ihnen gehören, ist **Aus Projekt entfernen** für jemanden gesperrt, der auch in einem Team ist, aus dem Sie ihn nicht entfernen können, und nennt die Teams, die ihn im Projekt halten, soweit Sie sie sehen dürfen. Beim Entfernen mehrerer Personen auf einmal wird er ausgelassen, und das wird gesagt.

Wo Single Sign-On oder SCIM dem Projekt von selbst Personen hinzufügt, kann jemand, dessen letztes Team [eine Berechtigung sperrt](/docs/permissions/index#erlauben-und-sperren), es nicht selbst verlassen, weil er ohne die Sperre zurückkäme: Jemand, der diese Berechtigung hat, etwa ein Projektinhaber, muss ihn aus dem Team nehmen.

Das Entfernen nimmt die Person aus jedem Team des Projekts. Sie verliert sofort den Zugriff, auch wenn sie angemeldet ist, wird aus den Bereitschaftsplänen und Eskalationsregeln genommen und erhält keine Benachrichtigungen des Projekts mehr. Ihr OneUptime-Konto wird nicht gelöscht, und Sie können sie wieder einladen. [Benutzer, Teams & Berechtigungen](/docs/permissions/index#benutzer) listet alles auf, was das Verlassen eines Projekts mitnimmt.

## Andere Wege in ein Projekt

- **Single Sign-On.** Wer sich zum ersten Mal über den Identitätsanbieter des Projekts anmeldet, kommt in die Teams, die der Anbieter nennt. Siehe [Rollen und Teams für SSO-Benutzer](/docs/identity/sso#rollen-und-teams-für-sso-benutzer).
- **SCIM.** Ihr Identitätsanbieter legt Personen an und fügt sie den Standard-Teams der Verbindung hinzu. Siehe [SCIM](/docs/identity/scim#so-wird-ein-projektbenutzer-bereitgestellt).
- **Das Admin Dashboard.** Auf einer selbst gehosteten Installation kann ein Master-Admin jemanden einem Projekt hinzufügen und die Einladung für die Person annehmen. Siehe [Benutzer, Teams & Berechtigungen](/docs/permissions/index#benutzer). Ein Master-Admin kann unter **Benutzer** mit **Benutzer erstellen** auch ein Konto für jemanden anlegen: Er gibt einen Namen und eine E-Mail-Adresse ein, und OneUptime sendet an diese Adresse einen Link zum Festlegen eines Passworts, der einmal und 7 Tage lang funktioniert. Um das Passwort stattdessen selbst festzulegen, öffnet er **Weitere Felder**. Wird die E-Mail nicht gesendet, bekommt er den Link angezeigt, um ihn selbst zu senden.

## Fehlerbehebung

:::details "This person has already been invited to this team, or is a member of it"
Die Person ist schon in diesem Team, als Mitglied oder mit einer noch nicht angenommenen Einladung. Öffnen Sie sie unter **Benutzer**, um ihre Teams zu sehen, oder laden Sie sie in ein anderes Team ein. Ist die Person noch nicht beigetreten, sendet **Einladung erneut senden** im Zeilenmenü der Person ihre Einladungs-E-Mail noch einmal.
:::

:::details "You have reached the user limit for the free plan"
In OneUptime Cloud hat ein Projekt im Free-Tarif Platz für eine Person. Ändern Sie den Tarif und laden Sie dann erneut ein. Siehe [Den Tarif ändern](/docs/configuration/billing#den-tarif-ändern).
:::

:::details "Too many invitations were sent to this email address in the last hour"
Ihr Projekt kann an eine Adresse 10 Einladungen pro Stunde senden, in seine Teams und zu seinen privaten Statusseiten zusammen. Einladungen anderer Projekte zählen nicht mit. Warten Sie eine Stunde und laden Sie die Person dann erneut ein.
:::

:::details "This invitation cannot be sent right now"
OneUptime sendet an eine Adresse höchstens 50 Einladungen pro Stunde aus allen Projekten zusammen, und diese würde darüber hinausgehen. Es wurde nichts erstellt. Versuchen Sie es in einer Stunde erneut.
:::

:::details "You can remove this person from only some of their teams, so you can't remove them from the project"
Ihre Rolle kann Personen nur aus einigen Teams des Projekts entfernen, etwa aus denen, die Ihnen gehören, und diese Person ist auch in anderen. Entfernen Sie sie auf ihrer Seite **Teams** aus Ihren eigenen Teams, oder bitten Sie einen Projektinhaber oder Projektadministrator, sie aus dem Projekt zu entfernen.
:::

:::details Die Einladungs-E-Mail kam nicht an, oder ihr Link ist abgelaufen
Die Einladung hängt nicht an der E-Mail. Bitten Sie die Person, sich mit der eingeladenen Adresse zu registrieren: OneUptime sendet an diese Adresse einen neuen Link, um das Konto fertig anzulegen. Wer schon ein Konto hat, meldet sich an und findet die Einladung vor.

Ob sie hinausging, sehen Sie auf dem Tab **E-Mail** der **Benachrichtigungsprotokolle** des Projekts: Die Zeile jeder Einladung sagt, ob sie gesendet wurde, und warum nicht. Auf einem selbst gehosteten Server findet ein Master-Admin außerdem jede E-Mail, die der Server nicht senden konnte, in dessen [E-Mail-Protokoll](/docs/emails/email-providers#sehen-was-der-server-gesendet-hat).

Auf einem selbst gehosteten Server, der noch keine E-Mails senden kann, kann auch die Registrierung keinen neuen Link per E-Mail senden: Sie bittet die Person stattdessen, nach ihrem Einladungslink zu fragen. Sobald der Admin des Servers [E-Mail eingerichtet](/docs/emails/smtp#das-formular-öffnen) hat, funktioniert die Registrierung wie oben. Bis dahin kann ein Master-Admin der Person einen neuen Link senden, der einmal funktioniert, nur für diese Adresse, 7 Tage lang: Öffnen Sie unter **Benutzer** das Zeilenmenü der Person, **⋯**, und klicken Sie auf **Einladungslink abrufen**.
:::

:::details Bei einer Person steht E-Mail nicht gesendet
Der Mail-Dienst hat die letzte Einladungs-E-Mail abgelehnt, also hat die Person nichts erhalten. Zeigen Sie auf **E-Mail nicht gesendet** oder tippen Sie darauf, um den Grund zu sehen, so wie ihn der Tab **E-Mail** der **Benachrichtigungsprotokolle** des Projekts nennt. Prüfen Sie die eingeladene Adresse, öffnen Sie dann, sobald E-Mail funktioniert, unter **Benutzer** das Zeilenmenü der Person, **⋯**, und klicken Sie auf **Einladung erneut senden**: Sobald die E-Mail versendet ist, erscheint die Person wieder als **Einladung gesendet**. Auf einem selbst gehosteten Server kann der Admin des Servers ihr stattdessen ihren Einladungslink senden: Ein Master-Admin klickt im selben Menü auf **Einladungslink abrufen**.
:::

:::details Bei einer Person steht E-Mail unzustellbar
Der Mail-Dienst hat die letzte Einladungs-E-Mail versendet, und der eigene Mailserver der Person hat sie endgültig abgelehnt, wie er es bei einer Adresse tut, die es nicht gibt, oder bei einem geschlossenen Postfach. Zeigen Sie auf **E-Mail unzustellbar** oder tippen Sie darauf, um die Antwort dieses Servers zu sehen, so wie sie der Tab **E-Mail** der **Benachrichtigungsprotokolle** des Projekts nennt. Prüfen Sie die eingeladene Adresse, öffnen Sie dann unter **Benutzer** das Zeilenmenü der Person, **⋯**, und klicken Sie auf **Einladung erneut senden**: Sobald die E-Mail versendet ist, erscheint die Person wieder als **Einladung gesendet**. Ist die Adresse falsch, klicken Sie im selben Menü auf **Aus Projekt entfernen**, und laden Sie die richtige Adresse ein.
:::

:::details Benutzer einladen meldet, dass Benutzer über SCIM Push Groups verwaltet werden
Ihr Identitätsanbieter verwaltet die Teams des Projekts. Laden Sie Personen im Identitätsanbieter ein oder entfernen Sie sie dort, oder schalten Sie Push Groups unter **Projekteinstellungen → Sicherheit → SCIM** aus, um sie hier zu verwalten.
:::

## Nächste Schritte

:::cards
- [Benutzer, Teams & Berechtigungen](/docs/permissions/index): Festlegen, was jedes Team tun darf.
- [Projekteinstellungen](/docs/configuration/project-settings): Alles, was für das ganze Projekt gilt.
- [Ihr Konto](/docs/introduction/your-account): Anmeldung, Profil und die Projekte, zu denen Sie gehören.
- [SCIM](/docs/identity/scim): Personen und Teams von Ihrem Identitätsanbieter verwalten lassen.
:::

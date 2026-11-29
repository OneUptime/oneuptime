# Überwachungs-Geheimnisse

Monitor-Geheimnisse halten die Passwörter, API-Schlüssel und Tokens, die Ihre Monitore brauchen, aus dem Monitor selbst heraus. Sie speichern einen Wert einmal, verschlüsselt, legen fest, welche Monitore ihn verwenden dürfen, und verweisen mit `{{monitorSecrets.NAME}}` darauf, wo immer der Monitor ihn braucht.

:::cards
- [Ein Geheimnis hinzufügen](#ein-geheimnis-hinzufügen): Einen Wert speichern und festlegen, wer ihn verwenden darf.
- [Den Zugriff wählen](#festlegen-welche-monitore-ein-geheimnis-verwenden-dürfen): Alle Monitore, bestimmte Monitore oder Monitore mit Beschriftungen.
- [Ein Geheimnis verwenden](#ein-geheimnis-verwenden): Wo `{{monitorSecrets.NAME}}` funktioniert.
- [Mit einem Einmalcode anmelden](#mit-einem-einmalcode-anmelden): Einen Monitor die Zwei-Faktor-Anmeldung einer Website bestehen lassen.
:::

## Wie Geheimnisse zu einem Monitor gelangen

Ein Geheimnis wird verschlüsselt gespeichert und nach dem Speichern nie wieder angezeigt. Bevor OneUptime einen Monitor an eine Sonde übergibt, ersetzt es jeden Verweis, den der Monitor verwenden darf, durch den entschlüsselten Wert; ein Verweis, den der Monitor nicht verwenden darf, bleibt, wie er geschrieben ist. Ein Einmalcode-Geheimnis ist die Ausnahme: Die Sonde erzeugt seinen Code erst, wenn die Prüfung läuft (siehe [Mit einem Einmalcode anmelden](#mit-einem-einmalcode-anmelden)).

```mermaid title="Wie ein Verweis auf ein Geheimnis ausgefüllt wird"
flowchart TB
    secret["Verschlüsseltes Geheimnis"] --> check{"Darf der Monitor es verwenden?"}
    check -->|Ja| value["Verweis durch den Wert ersetzt"]
    check -->|Nein| left["Verweis bleibt, wie er ist"]
    value --> run["Prüfung läuft mit dem Wert"]
```

Die Sonde, die die Prüfung ausführt, erhält den Wert. Ein Monitor, der ein Geheimnis verwendet, sollte daher auf Sonden laufen, denen Sie vertrauen: denen von OneUptime oder einer [benutzerdefinierten Sonde](/docs/probe/custom-probe), die Sie selbst betreiben.

## Bevor Sie beginnen

- **Der Growth-Tarif oder höher**, auf OneUptime Cloud. Selbst gehostete Installationen haben keine Tarife.
- **Eine Rolle, die Geheimnisse verwalten darf**: Projektinhaber, Projektadministrator oder eine benutzerdefinierte Rolle mit der Berechtigung Create Monitor Secret.

## Mit Geheimnissen arbeiten

### Ein Geheimnis hinzufügen

:::steps
1. Gehen Sie zu **Monitore → Einstellungen → Ausgehende Monitor-Geheimnisse** und klicken Sie auf **Monitor-Geheimnis erstellen**.
2. Geben Sie einen **Name** und den **Geheimniswert** ein. Der Name ist das, worauf Sie verweisen, zum Beispiel `ApiKey`. Er darf nur Buchstaben, Ziffern, Bindestriche (`-`) und Unterstriche (`_`) enthalten, und keine zwei Geheimnisse in einem Projekt teilen sich einen. Wählen Sie für den Zwei-Faktor-Einrichtungsschlüssel einer Website zuerst **Einmalcode (TOTP)** (siehe [Mit einem Einmalcode anmelden](#mit-einem-einmalcode-anmelden)).
3. Wählen Sie im Schritt **Zugriff**, welche Monitore es verwenden dürfen (siehe den nächsten Abschnitt), und klicken Sie dann auf **Monitor-Geheimnis erstellen**.
:::

> [!IMPORTANT]
> Geheimnisse werden verschlüsselt und sicher gespeichert. Der Wert des Geheimnisses wird nach dem Speichern nie wieder angezeigt — nicht in der Tabelle, nicht im Bearbeitungsformular und nicht über die API. Wenn Sie den Wert verlieren, müssen Sie ihn von dort holen, wo er herkam, und ihn erneut setzen. Um ein Geheimnis zu rotieren, verwenden Sie die Schaltfläche **Geheimwert aktualisieren** in seiner Zeile; Sie müssen es nicht löschen und neu erstellen. Dieselbe Schaltfläche ändert zusammen mit einem neuen Wert auch, was das Geheimnis enthält, **Text** oder **Einmalcode (TOTP)**, und Monitore, die das Geheimnis nutzen, übernehmen den neuen Typ bei ihrer nächsten Prüfung.

### Festlegen, welche Monitore ein Geheimnis verwenden dürfen

Jedes Geheimnis hat eine von drei Zugriffsoptionen:

| Option | Welche Monitore das Geheimnis verwenden dürfen | Wofür |
| --- | --- | --- |
| **Alle Monitore** | Jeder Monitor im Projekt, auch Monitore, die Sie später erstellen. | Ein Zugangsdatum, das viele Monitore teilen. |
| **Bestimmte Monitore** | Nur die Monitore, die Sie auswählen. Das ist der Standard, und Geheimnisse, die vor diesen Optionen erstellt wurden, funktionieren so. | Ein Zugangsdatum für einen oder wenige Monitore. |
| **Monitore mit Beschriftungen** | Monitore, die mindestens eine der Beschriftungen haben, die Sie auswählen. Fügen Sie einem Monitor eine dieser Beschriftungen hinzu, erhält er Zugriff, und entfernen Sie die Beschriftung, verliert er den Zugriff beim nächsten Lauf des Monitors. | Ein Zugangsdatum für eine Gruppe von Monitoren, die sich mit der Zeit ändert. |

Sie können die Option jederzeit mit **Bearbeiten** in der Zeile des Geheimnisses ändern. Nur die Liste der gewählten Option bleibt erhalten: Wechseln Sie zu **Alle Monitore**, werden die Monitor- und die Beschriftungsliste des Geheimnisses geleert, und wechseln Sie zwischen **Bestimmte Monitore** und **Monitore mit Beschriftungen**, wird die Liste geleert, von der Sie weggewechselt sind.

Ein Geheimnis ist nie für Monitore in einem anderen Projekt verfügbar.

> [!WARNING]
> Wer einen Monitor bearbeiten darf, der ein Geheimnis verwenden kann, kann dieses Geheimnis überallhin senden, wohin sich der Monitor verbindet. Mit **Alle Monitore** ist das jeder, der im Projekt Monitore erstellen oder bearbeiten darf. Mit **Monitore mit Beschriftungen** gehört auch jeder dazu, der einem Monitor eine dieser Beschriftungen hinzufügen darf.

Über die API ist die Zugriffsoption das Feld `monitorAccess`: `All Monitors`, `Specific Monitors` oder `Monitors With Labels`. Die Felder `monitors` und `labels` enthalten die Listen. Ein Geheimnis, das ohne `monitorAccess` erstellt wird, erhält `Specific Monitors`.

### Ein Geheimnis verwenden

Um ein Geheimnis zu verwenden, schreiben Sie `{{monitorSecrets.SECRET_NAME}}` in ein Feld, das Geheimnisse annimmt. Zum Beispiel sendet ein Request-Header `Authorization: Bearer {{monitorSecrets.ApiKey}}` den Wert des Geheimnisses `ApiKey`.

Diese Monitortypen und Felder nehmen Geheimnisse an:

| Monitortyp | Felder |
| --- | --- |
| API | Die URL, die Request-Header und der Request-Body sowie das Client-Zertifikat, der private Schlüssel und die Passphrase (mTLS) |
| Website | Die URL sowie das Client-Zertifikat, der private Schlüssel und die Passphrase (mTLS) |
| Ping, IP, Port, NTP, SSL-Zertifikat | Der Host oder die URL, die geprüft wird |
| DNS | Der Domänenname und der DNS-Server |
| DNSSEC, Domäne | Der Domänenname |
| SQL-Abfrage | Der Host, der Datenbankname, der Benutzername, das Passwort und die Abfrage |
| Datenbank-Integrität | Der Host, der Datenbankname, der Benutzername und das Passwort |
| Externe Statusseite | Die URL der Statusseite |
| Synthetischer Monitor, Benutzerdefinierter JavaScript-Code | Das Skript |
| Netzwerkgerät | Der SNMP-Community-String sowie die Authentifizierungs- und Privacy-Schlüssel von SNMPv3 |

Geheimnisse werden ausgefüllt, bevor das Skript eines Synthetischen Monitors oder eines Custom-JavaScript-Code-Monitors läuft, sodass ein Verweis wie `{{monitorSecrets.ApiKey}}` im Skript beim Ausführen der entschlüsselte Wert ist.

Verweist ein Monitor auf ein Geheimnis, das er nicht verwenden darf, bleibt der Verweis, wie er ist, und wird nicht durch den Wert ersetzt.

Wenn die Prüfung eines Monitors vom Typ API, Website oder Externe Statusseite fehlschlägt, nennt ihr Fehler die URL nur mit Schema, Host und Port, etwa `https://api.example.com`, sodass ein Geheimnis in der URL nie angezeigt wird.

Eine Prüfung kann den Wert eines Geheimnisses auch zurückgeben: Ein Browser nennt die URL einer Seite, die er nicht laden konnte, ein Skript protokolliert, was es enthält, und ein Server kann die Abfrage, die Header oder den Text zurückgeben, die er erhalten hat. OneUptime verbirgt den Wert überall, wo er in dem steht, was die Prüfung meldet: im Fehler, in den Protokollmeldungen und im Ergebnis eines Skripts, im Text und in den Headern einer Antwort sowie in der Fehlerursache der Prüfung und jedes Versuchs. So steht der Wert weder in den Protokollen des Monitors noch in seiner Zusammenfassung, im Ergebnis eines Monitortests oder in der Grundursache eines Vorfalls oder einer Warnung. OneUptime schreibt an seiner Stelle `[REDACTED]` und behält den Rest, sodass eine Seite unter `https://app.example.com/login?token={{monitorSecrets.Token}}`, die sich nicht laden lässt, als `https://app.example.com/login?token=[REDACTED]` gemeldet wird. Der Wert wird in jeder Groß- und Kleinschreibung gefunden und so, wie die Prüfung ihn auch geschrieben hat: prozentkodiert, in JSON oder HTML maskiert oder in Base64.

OneUptime verbirgt nicht:

- Einen Wert mit weniger als 4 Zeichen, Leerzeichen am Anfang und am Ende nicht mitgezählt. Ein so kurzer Wert ist Teil gewöhnlichen Textes, etwa von Zahlen und Wörtern.
- Was ein Screenshot zeigt. Ein Screenshot ist ein Bild, ein Geheimnis, das die Seite auf dem Bildschirm zeigt, ist also darin zu sehen.

Kriterien lesen eine Prüfung so, wie sie gemeldet wird. Schreiben Sie ein Kriterium gegen den Text rund um ein Geheimnis, etwa `ERR_NAME_NOT_RESOLVED` oder `token=`, statt gegen den Wert des Geheimnisses: Ein Kriterium sieht jeder, der den Monitor lesen kann.

Wenn Sie einen Monitor testen, bevor Sie ihn speichern, werden nur Geheimnisse ausgefüllt, die für **Alle Monitore** verfügbar sind, weil ein neuer Monitor in keiner Liste steht und noch keine Beschriftungen hat. Nachdem Sie den Monitor gespeichert haben, verwenden Tests jedes Geheimnis, das der Monitor verwenden darf.

## Mit einem Einmalcode anmelden

Manche Websites verlangen bei der Anmeldung einen Code aus einer Authenticator-App. Ein Geheimnis vom Typ **Einmalcode (TOTP)** enthält den Einrichtungsschlüssel dieser Website, sodass sich ein Monitor so anmelden kann wie Sie: Wo immer der Monitor das Geheimnis verwendet, erzeugt die Sonde den aktuellen Code nach ihrer eigenen Uhr, in dem Moment, in dem die Prüfung ihn braucht. Der Einrichtungsschlüssel wird wie jeder Geheimniswert verschlüsselt gespeichert und nie wieder angezeigt, und er wird nie in den Monitor geschrieben.

1. Schalten Sie die Zwei-Faktor-Anmeldung für das Konto ein, mit dem sich der Monitor anmeldet. Wo die Website einen QR-Code zeigt, wählen Sie stattdessen die manuelle Eingabe des Schlüssels, und kopieren Sie den Einrichtungsschlüssel oder den `otpauth://`-Link.
2. Gehen Sie zu **Monitore → Einstellungen → Ausgehende Monitor-Geheimnisse**, klicken Sie auf **Monitor-Geheimnis erstellen**, wählen Sie **Einmalcode (TOTP)** und fügen Sie den Schlüssel oder den Link in das Feld **Einrichtungsschlüssel** ein.
3. Prüfen Sie, ob der Code, der darunter als **Aktueller Code** erscheint, mit dem Code übereinstimmt, den Ihre Authenticator-App gerade anzeigt, und wählen Sie dann wie bei jedem Geheimnis im Schritt **Zugriff**, welche Monitore das Geheimnis verwenden dürfen.

| Was Sie einfügen | Die Codes, die der Monitor erzeugt |
| --- | --- |
| Ein Einrichtungsschlüssel, etwa `JBSW Y3DP EHPK 3PXP` | SHA1, 6 Ziffern und alle 30 Sekunden ein neuer Code: das, wovon jede Authenticator-App ausgeht |
| Ein `otpauth://totp/`-Link | Die Angaben `algorithm` (`SHA1`, `SHA256` oder `SHA512`), `digits` (`6` oder `8`) und `period` in Sekunden (`30`, wenn der Link keinen Wert dafür hat) aus dem Link |

| Monitortyp | Wohin der Code kommt und wann er erzeugt wird |
| --- | --- |
| API | `{{monitorSecrets.NAME}}` in der URL, einem Request-Header oder dem Request-Body, direkt bevor jeder Versuch gesendet wird |
| Synthetischer Monitor, Benutzerdefinierter JavaScript-Code | `{{monitorSecrets.NAME}}` im Skript, wenn das Skript startet, und `await oneuptime.getTotpCode("NAME")`, wenn das Skript den Code anfordert |

Jedes andere Feld behält `{{monitorSecrets.NAME}}` so, wie es geschrieben ist. Setzen Sie den Verweis in einem JSON-Request-Body in Anführungszeichen, wie in `{"otp": "{{monitorSecrets.LoginCode}}"}`, weil ein Code mit einer Null beginnen kann.

Eine Anmeldung erreicht die Abfrage des Codes meist erst einige Seiten nach dem Start des Skripts, fordern Sie den Code also dort an. Dieses Skript meldet sich mit einem Passwort und einem Einmalcode an:

```javascript
await page.goto("https://app.example.com/login");
await page.fill("#email", "monitoring@example.com");
await page.fill("#password", "{{monitorSecrets.AppPassword}}");
await page.click("button[type=submit]");

// The code is made now, when the sign-in asks for it.
await page.waitForSelector("#otp");
await page.fill("#otp", await oneuptime.getTotpCode("AppLoginCode"));
await page.click("button[type=submit]");

await page.waitForSelector(".dashboard", { timeout: 10000 });

return {
  data: { signedIn: true },
};
```

Die Sonde gibt nie einen Code heraus, der nur noch weniger als fünf Sekunden gilt, oder weniger als ein Drittel des Zeitraums, wenn der Zeitraum kürzer ist: Sie wartet stattdessen auf den nächsten Code, höchstens fünf Sekunden, und rechnet diese Wartezeit nicht in die Ausführungszeit der Prüfung ein. Jeder Code, den eine Prüfung erzeugt, erscheint als Sternchen, etwa `******`, in ihren Protokollmeldungen, ihrem Ergebnis, ihrem Fehler und den Namen ihrer Screenshots. Ein Screenshot ist ein Bild der Seite, machen Sie ihn also, bevor der Code eingegeben wird, oder nachdem die Seite weitergegangen ist.

> [!NOTE]
> Die Sonde erzeugt die Codes, daher braucht eine benutzerdefinierte Sonde OneUptime 17.1.0 oder neuer. Auf einer älteren läuft eine Prüfung, die einen Code braucht, nicht, sondern schlägt mit einem Satz fehl, der sagt, dass die Sonde aktualisiert werden muss; das Formular des Monitors und die Seite der Sonde nennen eine zu alte Sonde, und [Eine Sonde aktualisieren](/docs/probe/custom-probe#eine-sonde-aktualisieren) erklärt, wie. Auch die Uhr der Sonde muss stimmen, denn eine Sonde, die eine Minute falsch geht, erzeugt Codes, über die die Website schon hinaus ist.

## Fehlerbehebung

:::details Der Monitor sendet `{{monitorSecrets.NAME}}` wörtlich
Der Monitor darf das Geheimnis nicht verwenden, oder der Name stimmt nicht. Prüfen Sie die Zugriffsoption des Geheimnisses mit **Bearbeiten** in seiner Zeile, und ob der Name im Verweis genau der Name des Geheimnisses ist.
:::

:::details Beim Testen eines neuen Monitors wird das Geheimnis nicht ausgefüllt
Bevor ein Monitor gespeichert ist, werden nur Geheimnisse ausgefüllt, die für **Alle Monitore** verfügbar sind. Speichern Sie den Monitor und testen Sie ihn dann erneut.
:::

:::details Ein Feld ignoriert das Geheimnis
Nur die Felder in der Tabelle oben nehmen Geheimnisse an. In jedem anderen Feld wird `{{monitorSecrets.NAME}}` gesendet, wie es geschrieben ist.
:::

:::details Eine Prüfung zeigt `[REDACTED]`, wo ein Wert stand
Der Wert eines Geheimnisses stand in dem, was die Prüfung gemeldet hat, und OneUptime hat ihn verborgen. Der Text drumherum, etwa `token=[REDACTED]`, zeigt, wo das Skript oder die Anfrage das Geheimnis verwendet hat.
:::

:::details Die Website lehnt den Einmalcode ab
Prüfen Sie, ob der Code unter **Aktueller Code** beim Speichern des Geheimnisses mit Ihrer Authenticator-App übereinstimmte, ob die Uhr der Sonde stimmt und ob ein Verweis in einem JSON-Request-Body in Anführungszeichen steht. Wenn die Anmeldung eine Weile braucht, bis sie die Abfrage des Codes erreicht, fordern Sie den Code dort mit `oneuptime.getTotpCode` an.
:::

:::details Die Prüfung meldet, dass die Sonde zu alt ist, um Einmalcodes zu erzeugen
Die Sonde läuft mit einer Version vor OneUptime 17.1.0, die keine Einmalcodes erzeugen kann, daher wurde die Prüfung auf ihr nicht ausgeführt. Aktualisieren Sie die Sonde (siehe [Eine Sonde aktualisieren](/docs/probe/custom-probe#eine-sonde-aktualisieren)), oder lassen Sie den Monitor von Sonden mit 17.1.0 oder neuer prüfen.
:::

## Nächste Schritte

:::cards
- [API-Überwachung](/docs/monitor/api-monitor): Ein Geheimnis in einem Request-Header senden.
- [Synthetische Überwachung](/docs/monitor/synthetic-monitor): Ein Geheimnis in einem Browser-Skript verwenden.
- [SQL-Abfrage-Überwachung](/docs/monitor/sql-monitor): Ein Datenbankpasswort verschlüsselt halten.
:::

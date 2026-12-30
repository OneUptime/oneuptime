# Twilio-Integration

Ein selbst gehostetes OneUptime versendet SMS- und Sprachalarme über Ihr eigenes Twilio-Konto, und Sie bezahlen Twilio direkt. Die Twilio-Zugangsdaten speichern Sie im Dashboard von OneUptime, für ein Projekt oder für die ganze Installation. Eine Installation, die aus Code bereitgestellt wird, kann das installationsweite Konto stattdessen über Umgebungsvariablen festlegen, die das Helm-Chart und Docker Compose weitergeben: siehe [Das installationsweite Konto über Umgebungsvariablen festlegen](#das-installationsweite-konto-über-umgebungsvariablen-festlegen).

> [!NOTE]
> Eine alte Migration hat `TWILIO_ACCOUNT_SID`, `TWILIO_AUTH_TOKEN` und `TWILIO_PHONE_NUMBER` einmalig importiert; diese Variablen zu ändern, aktualisiert die Zugangsdaten einer bestehenden Installation nicht. Die `GLOBAL_TWILIO_`-Variablen unten tun es.

:::cards
- [Twilio-Konto vorbereiten](#1-twilio-konto-vorbereiten): Zugangsdaten, eine Telefonnummer und die Grenzen des Kontos.
- [Zugangsdaten speichern](#2-zugangsdaten-in-oneuptime-speichern): Für ein Projekt oder für die ganze Installation.
- [Netzwerkzugriff konfigurieren](#3-netzwerkzugriff-konfigurieren): Was Twilio auf Ihrem Server erreichen muss, und wann.
- [Telefonnummern verifizieren](#5-telefonnummern-der-teammitglieder-verifizieren): Wie die Nummern der Teammitglieder verifiziert werden.
:::

## 1. Twilio-Konto vorbereiten

:::steps
### Ihre Zugangsdaten kopieren

Öffnen Sie die [Twilio Console](https://console.twilio.com/) und kopieren Sie Ihre **Account SID** und Ihr **Auth Token**.

### Eine Telefonnummer besorgen

Besorgen Sie eine Twilio-Telefonnummer mit den SMS- und/oder Sprachfunktionen, die Sie brauchen; die Twilio Console zeigt, was jede Nummer kann. Verwenden Sie für Absender- und Empfängernummern das Format E.164 mit Ländervorwahl. Wo keine Nummer beides kann, besorgen Sie eine für Anrufe und eine für SMS: siehe [Getrennte Nummern für Anrufe und SMS](#getrennte-nummern-für-anrufe-und-sms).

### Die Grenzen des Kontos prüfen

Prüfen Sie das Guthaben des Kontos, die Berechtigungen für Zielländer und die geltenden Anforderungen an die Registrierung von Absendern. Testkonten haben Einschränkungen bei Empfängern, Regionen und anderem, die echte Warnungen von OneUptime verhindern können; lesen Sie vor dem Testen [Twilios Dokumentation zu Konten und Testphase](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account). Verwenden Sie für die Produktion ein aufgewertetes Konto.
:::

## 2. Zugangsdaten in OneUptime speichern

Speichern Sie die Zugangsdaten für ein Projekt oder einmal für die ganze Installation:

| | Projektkonfiguration | Installationsweite Konfiguration |
| --- | --- | --- |
| Wo | Die Karte **Twilio-Konfiguration** in **Weitere Einstellungen** unter **Projekteinstellungen > Benachrichtigungen > Benachrichtigungskanäle** | **Admin Dashboard > Einstellungen > Anrufe und SMS** |
| Wer sie festlegen kann | **Projektinhaber**, **Projektadministrator** oder **Create Call and SMS** in einer benutzerdefinierten Rolle | Ein Master-Admin |
| Wer ihr Auth Token lesen kann | **Projektinhaber**, **Projektadministrator** oder **Read Call and SMS** in einer benutzerdefinierten Rolle. Andere, die die Konfiguration sehen können, sehen den Rest davon; das Token wird verschlüsselt gespeichert | Ein Master-Admin |
| Verwendet für | SMS an die Mitglieder des Projekts, solange sie der Projektstandard für SMS ist, Anrufe an sie, solange sie der Projektstandard für Anrufe ist, die Statusseiten, denen sie zugewiesen ist, und die Richtlinien für eingehende Anrufe, die sie verwenden | SMS und Anrufe an die Mitglieder jedes Projekts, das keine Standardkonfiguration dafür hat |

So fügen Sie eine Projektkonfiguration hinzu:

:::steps
1. Gehen Sie zu **Projekteinstellungen > Benachrichtigungen > Benachrichtigungskanäle** und öffnen Sie **Weitere Einstellungen**.
2. Wählen Sie in **Twilio-Konfiguration** die Schaltfläche **Twilio-Konfiguration erstellen**.
3. Geben Sie einen Namen ein, und wählen Sie unter **Dieses Konto verwenden für**, was das Konto sendet: **Anrufe und SMS**, **Nur SMS** oder **Nur Anrufe**. Geben Sie dann **Twilio Account SID**, **Twilio Auth Token** und die Nummer ein, nach der die Auswahl fragt: **Twilio-Primärrufnummer** für Anrufe oder **Twilio-SMS-Rufnummern** für **Nur SMS**. Unter **Weitere Felder** geben Sie optional durch Kommas getrennte **Twilio-Sekundärrufnummern** für andere Länder ein, und **Twilio-SMS-Rufnummern**, wenn Ihre Nummern keine SMS senden können.
4. **Als Projektstandard festlegen** ist bei der ersten Konfiguration des Projekts eingeschaltet, sodass die SMS und Anrufe an die Mitglieder des Projekts, einschließlich der Bereitschaftsbenachrichtigungen, gleich nach dem Speichern darüber laufen. Schalten Sie es aus, wenn dieses Konto nur für Statusseiten oder eingehende Anrufe gedacht ist. Eine spätere Konfiguration beginnt mit ausgeschaltetem Schalter: Schalten Sie ihn ein oder wählen Sie im Zeilenmenü der Konfiguration **Als Projektstandard festlegen**, um diese Nachrichten dorthin zu verlegen. Eine API-Anfrage, die `isProjectDefault` weglässt, wird genauso behandelt. Bei einer Konfiguration, die nur die SMS oder nur die Anrufe übernehmen würde, sagt das Menü, welche: **Als Projektstandard für SMS festlegen** oder **Als Projektstandard für Anrufe festlegen**.
5. Speichern Sie. Ein Projekt hat einen Standard für SMS und einen für Anrufe, sodass eine auf **Nur SMS** und eine auf **Nur Anrufe** gestellte Konfiguration beide der Standard sein können: siehe [Ein Konto nur für SMS oder nur für Anrufe](#ein-konto-nur-für-sms-oder-nur-für-anrufe). Statusseiten verwenden die Konfiguration, die jeder Statusseite ausdrücklich zugewiesen ist.

> [!IMPORTANT]
> **SMS** und **Telefonanrufe** sind in jedem Projekt zunächst ausgeschaltet, und solange sie aus sind, kann niemand im Projekt eine Telefonnummer dafür hinzufügen. Ein Projektinhaber, ein **Abrechnungs-Administrator** oder jemand mit **Manage Billing** schaltet sie in der Karte **Benachrichtigungskanäle** auf derselben Seite ein.
:::

Für einen installationsweiten Standard kann ein Administrator stattdessen **Admin Dashboard > Einstellungen > Anrufe und SMS** öffnen, wählen, was das Konto sendet, die Twilio-Zugangsdaten und Telefonnummern bearbeiten und speichern. Die Benachrichtigungen der Mitglieder verwenden diese globale Konfiguration, wenn ihr Projekt keinen Standard hat. Halten Sie das Auth Token vertraulich.

### Das installationsweite Konto über Umgebungsvariablen festlegen

Eine neue Installation kann mit funktionierenden SMS und Anrufen starten, ohne dass etwas von Hand einzurichten ist: Legen Sie das installationsweite Konto über Umgebungsvariablen fest, aus Terraform oder dem, womit Sie OneUptime sonst bereitstellen. Sobald `GLOBAL_TWILIO_ACCOUNT_SID` gesetzt ist, ist das Konto das, das die Variablen beschreiben. Das unter **Admin Dashboard > Einstellungen > Anrufe und SMS** gespeicherte Konto wird nicht verwendet, und diese Seite zeigt dieses Konto schreibgeschützt an, jedes Feld mit der Variable, die es festlegt. Lassen Sie `GLOBAL_TWILIO_ACCOUNT_SID` leer, um das Konto stattdessen im Admin Dashboard einzurichten. Projektkonfigurationen sind davon nicht betroffen.

| Variable | Helm-Wert | Was sie enthält |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | Die Account SID. Erst wenn sie gesetzt ist, liest OneUptime die anderen Variablen |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken` oder ein Secret, das in `twilio.existingSecret.name` genannt ist | Das Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms` (auch wenn leer), `sms-only` oder `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | Die Nummer, von der Anrufe ausgehen, mit Landesvorwahl. Für `sms-only` nicht nötig |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | Optional, durch Kommas getrennt: Nummern, die für Empfänger in ihrem Land statt der primären verwendet werden |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | Durch Kommas getrennte Nummern, von denen jede SMS ausgeht. Für `sms-only` erforderlich |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | Optional: die Stimme, mit der Anrufe sprechen, eine der Stimmen unter [Die Stimme, mit der Anrufe sprechen](#die-stimme-mit-der-anrufe-sprechen). Sie wird mit oder ohne `GLOBAL_TWILIO_ACCOUNT_SID` gelesen, und solange sie gesetzt ist, zeigt **Stimme für Anrufe** im Admin Dashboard sie schreibgeschützt an |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | Optional: `true` oder `false`, ob jedes Projekt seine eigene Stimme wählt, wie unter [Projekte, die ihre eigene Stimme wählen](#projekte-die-ihre-eigene-stimme-wählen). Sie wird mit oder ohne `GLOBAL_TWILIO_ACCOUNT_SID` gelesen, und solange sie gesetzt ist, zeigt **Projekte ihre Stimme für Anrufe wählen lassen** im Admin Dashboard sie gesperrt an |

Mit Helm setzen Sie sie unter `twilio` in Ihren Values. Damit das Auth Token nicht in den Values steht, die Helm mit jedem Release speichert, legen Sie es in einem eigenen Secret ab und nennen dieses Secret in `twilio.existingSecret.name`:

```bash
kubectl create secret generic oneuptime-twilio --namespace oneuptime \
  --from-literal=authToken=YOUR_TWILIO_AUTH_TOKEN
```

```yaml
twilio:
  accountSid: ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX
  usedFor: calls-and-sms
  primaryPhoneNumber: "+14155550100"
  existingSecret:
    name: oneuptime-twilio
```

Setzen Sie Telefonnummern in einer Values-Datei in Anführungszeichen und übergeben Sie sie mit `--set-string` statt mit `--set`: Ohne Anführungszeichen ist `+14155550100` eine Zahl, die das Chart ablehnt. Das Chart lehnt außerdem andere `twilio`-Werte ohne `twilio.accountSid` ab (alle außer `twilio.callVoice` und `twilio.letProjectsChooseCallVoice`, die gelten, gleich, wer das Konto festlegt), eine Account SID ohne Auth Token, ein Auth Token, das sowohl in `twilio.authToken` als auch in einem Secret angegeben ist, einen `twilio.callVoice`, der keine der Stimmen ist, und einen `twilio.letProjectsChooseCallVoice`, der weder `true` noch `false` ist. Mit Terraform setzen Sie dieselben Werte an einem `helm_release`, das Auth Token als sensiblen Wert.

Mit Docker Compose setzen Sie die `GLOBAL_TWILIO_`-Einstellungen in `config.env` und führen dann `npm run start` aus, um die Container neu zu erstellen.

OneUptime liest die Variablen beim Start. Ist eine davon falsch, etwa eine Telefonnummer, die OneUptime nicht lesen kann, oder ein fehlendes Auth Token, sendet das Konto keine SMS und tätigt keine Anrufe, bis das behoben ist; das Log des Servers, **Admin Dashboard > Einstellungen > Anrufe und SMS** und die Checkliste unter `/admin/setup` nennen die Variable. Eine `GLOBAL_TWILIO_CALL_VOICE`, die keine Stimme nennt, die OneUptime anbietet, verhindert keinen Anruf: Anrufe sprechen mit der Standardstimme des Kontos, bis sie korrigiert ist, und dieselben drei Stellen nennen sie. Eine `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE`, die weder `true` noch `false` ist, lässt kein Projekt seine Stimme wählen, bis sie korrigiert ist, und dieselben drei Stellen nennen auch sie. Das Auth Token wird nie angezeigt. Um das Konto zu ändern, ändern Sie die Variablen und starten OneUptime neu: Das Admin Dashboard ändert es nicht.

### Projektkonfigurationen mit Terraform verwalten

Eine Projektkonfiguration ist auch die Ressource `oneuptime_call_and_sms_config` des [Terraform-Providers](/docs/terraform/index), und eine Datenquelle mit demselben Namen liest eine. Das Auth Token ist sensibel, deshalb geben Pläne, Logs und Ausgaben es nie aus. Übergeben Sie es in einer sensiblen Variable:

```hcl
variable "twilio_auth_token" {
  type      = string
  sensitive = true
}

resource "oneuptime_call_and_sms_config" "production" {
  name                        = "Production Twilio"
  used_for                    = "Calls and SMS"
  twilio_account_sid          = "ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"
  twilio_auth_token           = var.twilio_auth_token
  twilio_primary_phone_number = "+14155550100"
  is_project_default          = true
}
```

- **Projektstandard.** Terraform macht eine Konfiguration nur mit `is_project_default = true` zum Projektstandard. Fehlt die Angabe, sendet Terraform `false`, sodass die erste Konfiguration eines Projekts nicht wie im Dashboard zum Standard wird. Setzen Sie es für jede Art von Nachricht an nur einer Konfiguration: Zwei mit demselben `used_for`, die es beide setzen, nehmen sich den Standard bei jedem Apply gegenseitig weg. `is_project_default_for_sms` und `is_project_default_for_calls` setzt OneUptime, Terraform liest sie nur.
- **Telefonnummern.** Schreiben Sie jede Nummer mit `+` und der Landesvorwahl. Leerzeichen, Bindestriche, Punkte und Klammern zwischen den Ziffern sind kein Problem: OneUptime speichert `+1 415 555 0100` als `+14155550100`, und Terraform erkennt darin die Nummer, die Sie geschrieben haben, sodass ein Plan keine Änderung zeigt.
- **API-Schlüssel.** Der Schlüssel, den Terraform verwendet, muss das Auth Token lesen können: **Projektinhaber**, **Projektadministrator** oder **Read Call and SMS** in einer benutzerdefinierten Rolle, zusätzlich zum Erstellen und Bearbeiten von Konfigurationen. Mit einem Schlüssel, der das nicht kann, schlägt das Lesen der Konfiguration fehl, und die Fehlermeldung nennt, wer das Token lesen darf.
- **Verweise.** `call_sms_config_id` einer Statusseite und `project_call_sms_config_id` einer Richtlinie für eingehende Anrufe nehmen die `id` der Konfiguration.

### Getrennte Nummern für Anrufe und SMS

Eine Twilio-Nummer kann Anrufe tätigen und SMS senden, oder nur eines von beiden, und in manchen Ländern kann keine Nummer beides: Nationale Nummern können reine Sprachnummern sein, während SMS eine Mobilnummer brauchen. Eine Konfiguration, die eines Projekts oder die der Installation, kann unter **Weitere Felder** Nummern für SMS aufführen:

| Feld | Was davon ausgeht |
| --- | --- |
| **Twilio-Primärrufnummer** | Anrufe, und SMS, solange keine SMS-Nummern aufgeführt sind |
| **Twilio-Sekundärrufnummern** | Anrufe, und SMS, solange keine SMS-Nummern aufgeführt sind, an Empfänger im Land der jeweiligen Nummer |
| **Twilio-SMS-Rufnummern** | Jede SMS, sobald sie aufgeführt sind: von der Nummer im Land des Empfängers, sonst von der ersten |

Wenn Ihre Nummer nur Anrufe tätigen kann, behalten Sie sie als **Twilio-Primärrufnummer** und geben Sie unter **Twilio-SMS-Rufnummern** eine Nummer ein, die SMS senden kann, etwa eine Mobilnummer. Sobald eine Konfiguration SMS-Nummern aufführt, geht keine SMS mehr von ihren anderen Nummern aus; führen Sie also jede Nummer auf, die SMS senden soll.

Eine Konfiguration ohne SMS-Nummern sendet SMS wie bisher von denselben Nummern wie Anrufe. **Test-SMS senden** und **Testanruf senden** gehen von der Nummer aus, von der eine echte SMS oder ein echter Anruf an denselben Empfänger ausginge. Lehnt Twilio eine SMS mit dem Fehler 21606 ab, kann die Nummer keine SMS senden: Fügen Sie unter **Twilio-SMS-Rufnummern** eine hinzu, die es kann.

> [!NOTE]
> Welche Nummern SMS senden können und ob ein Absender zuerst registriert werden muss, ist von Land zu Land verschieden: Wo eine Registrierung vorgeschrieben ist, kann eine SMS von einer nicht registrierten Nummer blockiert oder als Spam markiert werden. Bevor Sie sich auf eine Nummer verlassen, prüfen Sie [Twilios SMS-Richtlinien](https://www.twilio.com/en-us/guidelines/sms) für jedes Land, in das Sie senden.

### Ein Konto nur für SMS oder nur für Anrufe

Ein Konto, das Sie nur für SMS oder nur für Anrufe verwenden, braucht keine Nummer für das andere. Wählen Sie das unter **Dieses Konto verwenden für**, und das Formular fragt nur nach den Nummern, die diese Auswahl braucht:

| Auswahl | Nummern, die sie braucht | Was nie darüber geht |
| --- | --- | --- |
| **Anrufe und SMS** | **Twilio-Primärrufnummer** | Nichts |
| **Nur SMS** | **Twilio-SMS-Rufnummern** | Anrufe |
| **Nur Anrufe** | **Twilio-Primärrufnummer** | SMS |

Ein Projekt hat einen Standard für SMS und einen Standard für Anrufe, und eine Konfiguration ist der Standard für das, was sie sendet. Im Zeilenmenü einer Konfiguration macht **Als Projektstandard für SMS festlegen** oder **Als Projektstandard für Anrufe festlegen** sie zum Standard für das, was sie sendet, und lässt den anderen Standard, wie er ist, sodass eine auf **Nur SMS** und eine auf **Nur Anrufe** gestellte Konfiguration beide der Standard sein können. Eine auf **Anrufe und SMS** gestellte Konfiguration übernimmt beides. Die Spalte **Projektstandard** zeigt, wofür jede Konfiguration der Standard ist, und **Nicht mehr als Projektstandard nutzen** im Zeilenmenü beendet das.

Was kein Standard sendet, geht so hinaus wie ohne Konfiguration: Solange der einzige Standard auf **Nur SMS** gestellt ist, gehen Anrufe an die Mitglieder des Projekts über die installationsweite Konfiguration. Kann keine Konfiguration eine Nachricht senden, steht im Protokoll der Nachricht, dass die Konfiguration des Projekts dafür nicht verwendet wird, und wer das ändern kann.

Statusseiten bieten nur die Konfigurationen an, die SMS senden, und **Test-SMS senden** und **Testanruf senden** erscheinen nur für das, was eine Konfiguration sendet. Jede bestehende Konfiguration ist wie bisher auf **Anrufe und SMS** gestellt. Über die API und Terraform ist die Auswahl das Feld `usedFor`, und eine Konfiguration ohne die Nummern, die ihre Auswahl braucht, wird abgelehnt.

### Die Stimme, mit der Anrufe sprechen

Anrufe sprechen mit der Stimme, die Ihr Twilio-Konto standardmäßig verwendet: der kostenlosen Basic-Stimme von Twilio, sofern Sie in der Twilio Console keine andere gewählt haben. Laut Twilio sind die Basic-Stimmen nicht für den Produktiveinsatz gedacht, daher kann jedes Konto stattdessen mit einer dieser neuronalen Stimmen sprechen. Die Stimme des installationsweiten Kontos wählen Sie in der Karte **Stimme für Anrufe** unter **Admin Dashboard > Einstellungen > Anrufe und SMS**, die einer Projektkonfiguration in **Stimme für Anrufe** unter **Weitere Felder**. Um die Stimme des installationsweiten Kontos per Code festzulegen, verwenden Sie `GLOBAL_TWILIO_CALL_VOICE` (`twilio.callVoice` mit Helm): siehe [Das installationsweite Konto über Umgebungsvariablen festlegen](#das-installationsweite-konto-über-umgebungsvariablen-festlegen).

| Stimme | Anbieter | Wie sie klingt |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | Amerikanisches Englisch, weibliche Stimme |
| `Polly.Matthew-Neural` | Amazon Polly | Amerikanisches Englisch, männliche Stimme |
| `Polly.Amy-Neural` | Amazon Polly | Britisches Englisch, weibliche Stimme |
| `Polly.Brian-Neural` | Amazon Polly | Britisches Englisch, männliche Stimme |
| `Google.en-US-Neural2-F` | Google | Amerikanisches Englisch, weibliche Stimme |
| `Google.en-US-Neural2-J` | Google | Amerikanisches Englisch, männliche Stimme |

Jeder Anruf über das Konto spricht mit dieser Stimme: Bereitschaftsanrufe und die Antwort auf die gedrückte Taste, die auf der Mailbox hinterlassene Nachricht, Verifizierungscodes, **Testanruf senden** und die Begrüßungen einer Richtlinie für eingehende Anrufe. Mit diesen Stimmen wird eine Nummer wie `INC-42` per SSML buchstabiert, was natürlicher klingt als die durch Leerzeichen getrennten Buchstaben, die andere Stimmen erhalten. Twilio berechnet diese Stimmen dem Konto, das den Anruf tätigt: $0.0032 pro 100 Zeichen im November 2026, weniger als 3 US-Cent für den Anruf einer Alarmierung, in jeder Sprache. Siehe [Twilios Preise für Sprachanrufe](https://www.twilio.com/en-us/voice/pricing/us). Lassen Sie **Stimme für Anrufe** leer, um die Standardstimme des Kontos zu behalten. Über die API und Terraform ist die Stimme das Feld `twilioCallVoice`, und eine Stimme, die nicht in der Tabelle steht, wird abgelehnt.

#### Anrufe in anderen Sprachen

Ein Bereitschaftsanruf an jemanden, der OneUptime in einer anderen Sprache nutzt, ist in dieser Sprache, wenn das Konto mit einer der Stimmen oben spricht: Seine Worte sind in dieser Sprache geschrieben, und eine Stimme dieser Sprache spricht sie, eine Frauenstimme, wenn das Konto mit einer Frauenstimme spricht, und eine Männerstimme, wenn es mit einer Männerstimme spricht. Die Aufforderung, die Angaben, die wiederholt werden, wenn keine Taste gedrückt wird, die Antwort auf eine falsche Taste und die Antworten auf die Tasten sind alle in dieser Sprache, und die Tasten bleiben 1 und 2. Dies sind die Stimmen aus Twilios Liste der neuronalen Stimmen, geprüft am 27. November 2026; sie kosten so viel wie die Stimmen oben:

| Sprache | Frauenstimme | Männerstimme |
| --- | --- | --- |
| Deutsch | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| Französisch | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| Spanisch | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| Italienisch | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| Portugiesisch | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| Niederländisch | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| Dänisch | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| Norwegisch | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| Schwedisch | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| Russisch | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| Japanisch | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| Koreanisch | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| Vereinfachtes Chinesisch | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| Traditionelles Chinesisch | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| Hindi | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| Arabisch | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| Persisch | Keine: Anrufe sind auf Englisch | Keine: Anrufe sind auf Englisch |

Weder Amazon Polly noch Google hat eine persische Stimme, daher ist ein Anruf an jemanden, der OneUptime auf Persisch nutzt, auf Englisch, wie jeder Anruf über ein Konto, das seine Standardstimme behält, die nur Englisch spricht. Das Log eines Anrufs bewahrt, was der Anruf gesagt hat, in der Sprache, in der er es gesagt hat. Auch der Anruf, der eine Telefonnummer verifiziert, ist in der Sprache der Person, der die Nummer gehört: Er sagt seinen Code dreimal, Ziffer für Ziffer, mit einer Pause zwischen den Ziffern. Das gilt auch für **Testanruf senden** und den Testanruf unter **Admin Dashboard > Einstellungen > Anrufe und SMS**, jeweils in der Sprache der Person, die ihn sendet. Die Begrüßungen einer Richtlinie für eingehende Anrufe werden in der Sprache gesprochen, in der sie laut ihrem Team geschrieben sind, von der Stimme dieser Sprache, die von derselben Art ist wie die des Kontos: siehe [Nachrichten in Ihrer Sprache](/docs/on-call/incoming-call-policy#nachrichten-in-ihrer-sprache). Über Ihr eigenes [SMS- und Anruf-Gateway](/docs/self-hosted/sms-and-call-gateway) erhält ein Anruf seine Worte auf Englisch und in der Sprache der Person, Persisch eingeschlossen, und Ihr Gateway wählt die Stimme.

#### Projekte, die ihre eigene Stimme wählen

Auf einer selbst gehosteten Installation kann ein Master-Administrator jedes Projekt die Stimme seiner Anrufe über das installationsweite Konto wählen lassen: Schalten Sie **Projekte ihre Stimme für Anrufe wählen lassen** in der Karte **Stimmen der Projekte** unter **Admin Dashboard > Einstellungen > Anrufe und SMS** ein. Ein **Projektinhaber** oder **Projektadministrator** wählt sie dann in der Karte **Stimme für Anrufe** in **Weitere Einstellungen** unter **Projekteinstellungen > Benachrichtigungen > Benachrichtigungskanäle**, und ein Projekt, das keine wählt, spricht mit der Stimme der Installation. Twilio berechnet die Stimme jedes Projekts dem installationsweiten Konto, daher ist der Schalter anfangs aus, und wer ihn ausschaltet, setzt jedes Projekt wieder auf die Stimme der Installation zurück. OneUptime Cloud bietet das nicht an: Wählen Sie eine Stimme mit einer eigenen Projektkonfiguration. Über die API ist die Stimme das Feld `callVoice` des Projekts, das abgelehnt wird, solange der Schalter aus ist. Um den Schalter per Code festzulegen, setzen Sie `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` (`twilio.letProjectsChooseCallVoice` mit Helm) auf `true` oder `false`: Solange die Variable gesetzt ist, wird der Schalter gesperrt angezeigt, mit dem Namen der Variable, und lässt sich nur dort ändern.

### Mailbox bei Bereitschaftsanrufen

Für Twilio ist ein Anruf, den die Mailbox annimmt, angenommen, wie einer, den eine Person annimmt. Deshalb fragt jeder Bereitschaftsanruf Twilio im Hintergrund, ob eine Person oder die Mailbox ihn angenommen hat, mit der [Anrufbeantworter-Erkennung](https://www.twilio.com/docs/voice/answering-machine-detection): Wer abnimmt, hört die Alarmierung sofort. Ein Anruf, den die Mailbox annimmt, gilt als nicht angenommen, wie einer, der ins Leere läuft, und die Alarmierung geht weiter wie bei einem verpassten Anruf. Sobald die Ansage endet, hinterlässt OneUptime eine kurze Nachricht mit dem, was der Anruf sagte. Das Log des Anrufs sagt, ob eine Nachricht hinterlassen wurde, ebenso der Feed des Vorfalls: „Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left.“

Twilio berechnet die Anrufbeantworter-Erkennung für jeden angenommenen Anruf, den es prüft, dem Konto, das den Anruf tätigt: dem installationsweiten Konto oder der eigenen Konfiguration des Projekts. Sie ist für jedes Projekt eingeschaltet. Um sie auszuschalten, schalten Sie **Mailbox bei Bereitschaftsanrufen** in **Weitere Einstellungen** unter **Projekteinstellungen > Benachrichtigungen > Benachrichtigungskanäle** aus: Ein Anruf, den die Mailbox annimmt, gilt dann wie bisher als angenommen. **Testanruf senden** und eingehende Anrufe werden nie geprüft. Wie die Anrufergebnisse braucht sie einen Server, den Twilio erreichen kann: siehe den nächsten Abschnitt.

## 3. Netzwerkzugriff konfigurieren

Das Senden funktioniert allein mit ausgehendem Zugriff. Zustellungsupdates, Anrufergebnisse, die Bestätigung per Tastatur und eingehende Anrufe brauchen eine Verbindung von Twilio zu Ihrem Server.

```mermaid title="Ausgehendes Senden, eingehende Callbacks"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as Telefon der<br/>zuständigen Person
    O->>T: Eine SMS senden oder<br/>einen Anruf starten
    T->>P: SMS oder Sprachanruf
    T-->>O: Callback mit dem<br/>SMS-Zustellungsstatus
    P->>T: Drückt 1 zur Bestätigung
    T-->>O: Callback mit der<br/>Tastatureingabe
```

Eine private Installation braucht DNS-Auflösung und ausgehendes HTTPS über TCP 443 zu Twilio, um SMS und Anrufe abzusetzen. Twilio empfiehlt, ausgehendes HTTPS zu `*.twilio.com` zu erlauben, weil seine API-Adressen dynamisch sind; siehe [Twilio-IP-Adressen](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses). Wenden Sie das auf den ausgehenden Verkehr des Workloads der OneUptime-Anwendung an, einschließlich Kubernetes-NetworkPolicies und externer Firewalls.

Ob Twilio eingehend zugreifen muss, hängt von der Funktion ab:

| Funktion | Muss Twilio OneUptime erreichen? |
| --- | --- |
| SMS absetzen | Nein. Updates zum Zustellungsstatus brauchen jedoch einen Callback. |
| Ein einfacher Test-Sprachanruf | Nein. OneUptime liefert die gesprochenen Anweisungen mit der ausgehenden API-Anfrage. |
| Erkennen, ob ein Bereitschaftsanruf angenommen wurde | Ja. Twilio meldet, wie jeder Anruf endete und ob eine Person oder die Mailbox ihn angenommen hat, damit der Feed des Vorfalls sagen kann, wenn eine Person nicht abgenommen hat. Anrufe gehen auch ohne das hinaus. |
| 1 drücken, um einen Bereitschaftsalarm zu bestätigen | Ja. Twilio übermittelt die Tastatureingabe an OneUptime. |
| Richtlinien für eingehende Anrufe | Ja. Twilio fragt Anrufanweisungen ab und meldet die Ergebnisse der Wahl. |

Dies sind die externen Pfade über das Nginx-Gateway von OneUptime. Die Platzhalter sind bei jeder Benachrichtigung anders:

| Methode | Pfad | Zweck |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | Zustellungsstatus der SMS |
| POST | `/notification/call/status-callback/:callLogId/:token` | Anrufergebnis |
| POST | `/notification/call/amd-callback/:callLogId/:token` | Ob eine Person oder die Mailbox einen Bereitschaftsanruf angenommen hat |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | Bestätigung per Tastatur |
| POST | `/notification/incoming-call/voice` | Optionale Anweisungen für eingehende Anrufe |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | Optionale Ergebnisse der Weiterleitung eingehender Anrufe |
| POST | `/notification/incoming-call/ended` | Optionales Ende eines eingehenden Anrufs |

OneUptime erzeugt die URLs für SMS, Anrufergebnisse und Bestätigung automatisch. Ersetzen Sie deren Tokens nicht durch eine statische Webhook-URL. Für eingehende Anrufe folgen Sie [Richtlinien für eingehende Anrufe](/docs/on-call/incoming-call-policy); dort wird der Webhook der Nummer konfiguriert, wenn Sie eine Nummer zuordnen.

Twilio verlangt [öffentlich erreichbare Webhook-URLs](https://www.twilio.com/docs/usage/webhooks/webhooks-overview). Verwenden Sie ein öffentlich vertrauenswürdiges TLS-Zertifikat und erhalten Sie über Proxys hinweg den ursprünglichen Host, das Protokoll, den Pfad, die Abfrageparameter, den Body und den Header `X-Twilio-Signature`. Jeder Callback in der Tabelle prüft die Signatur von Twilio, erstellt mit dem Auth Token des Twilio-Kontos, das die SMS gesendet oder den Anruf getätigt hat: der Twilio-Konfiguration des Projekts oder des installationsweiten Kontos. Die Callbacks für SMS-Zustellung, Anrufergebnis und Mailbox prüfen zusätzlich das Token in ihrer URL, die Bestätigung per Tastatur das signierte Token in ihrer Abfrage: Die Signatur zeigt, dass eine Anfrage von Twilio stammt, und das Token, um welche SMS oder welchen Anruf es geht. Ein Callback, dessen Signatur nicht passt, wird mit 403 abgelehnt und ändert nichts. Legen Sie Tokens nicht in gemeinsam genutzten Logs oder Screenshots offen. Siehe [Twilio-Webhook-Sicherheit](https://www.twilio.com/docs/usage/webhooks/webhooks-security).

> [!IMPORTANT]
> Twilio signiert genau die URL, die es aufruft, und jeden Parameter, den es sendet. Deshalb lehnt OneUptime einen Callback ab, den ein Proxy unterwegs verändert hat, und SMS-Zustellstatus, Anrufergebnisse und Bestätigungen per Tastatur werden nicht mehr aktualisiert. Prüfen Sie, dass jeder Proxy zwischen Twilio und OneUptime den Pfad, den Query-String, den Body und den Header `X-Twilio-Signature` unverändert und ohne Weiterleitung durchreicht. OneUptime prüft die Signatur gegen die URL, die `HOST` und `HTTP_PROTOCOL` ergeben, und gegen die, die die Header `Host`, `X-Forwarded-Host` und `X-Forwarded-Proto` der Anfrage nennen. Es genügt also, wenn eine davon die öffentliche URL ist, die Twilio aufgerufen hat. Lehnt OneUptime einen Callback ab, steht im Log des Servers eine Zeile, deren Meldung mit `Twilio callback refused` beginnt und den Grund nennt, ohne die Tokens oder das Auth Token, auf jeder Log-Stufe, solange das Logging nicht ausgeschaltet ist. Jede Art von Callback erhält höchstens eine solche Zeile pro Minute, mit der Zahl der abgelehnten Callbacks dieser Art, sodass ein Proxy, der jeden Callback verfälscht, das Log nicht überflutet.

OneUptime-Zustand im Admin Dashboard meldet, wenn die Callbacks von Twilio abgewiesen werden oder nicht ankommen, und der Doctor ebenso. „Twilio-Callbacks abgewiesen“ ist ein Befund für jede Art von Callback, die OneUptime in den letzten 24 Stunden abgewiesen hat: Tastendrücke, Anrufstatus, Berichte der Anrufbeantworter-Erkennung oder SMS-Zustellstatus. Er nennt, wie viele abgewiesen wurden, wann der letzte war und warum, ohne die Tokens oder das Auth Token, und er verschwindet einen Tag nach der letzten Abweisung: Ein seither angenommener Callback dieser Art beendet ihn nicht, da die Callbacks eines Projekts weiterhin abgewiesen werden können, während die anderer durchgehen. „Twilio-Callbacks erreichen diesen Server nicht“ sagt, dass 10 oder mehr SMS und Anrufe, die in den letzten 24 Stunden über Twilio gesendet wurden, seit mehr als 30 Minuten auf ihren Status warten und dass kein Callback mehr ankam, nachdem die neueste davon gesendet wurde: Die SMS bleiben auf „Wird gesendet“ und die Anrufe auf „Wird angerufen“. Er verschwindet, sobald wieder Callbacks ankommen. Beide sind eine Warnung, und zu beheben, solange Bereitschaftsanrufe über Twilio hinausgehen, da das Drücken der 1 zum Bestätigen dann nicht funktioniert. Ein abgewiesener Tastendruck ist immer zu beheben: Es war eine Einsatzkraft, die bestätigt hat. Abgewiesene Callbacks deuten auf einen Proxy hin, der sie verändert, oder darauf, dass sich Host, Protokoll oder Auth Token zwischen einem Versand und seinen Callbacks geändert haben, wie der Hinweis oben sagt. Callbacks, die nie ankommen, deuten auf einen Server hin, den Twilio nicht erreicht: Veröffentlichen Sie ihn, wie der nächste Abschnitt zeigt. Das Support-Bundle enthält die Zahlen für jede Art von Callback und wie viele SMS und Anrufe noch warten.

### Callbacks aus einer privaten Installation veröffentlichen

:::steps
1. Veröffentlichen Sie DNS für Ihren OneUptime-Hostnamen, zum Beispiel `oneuptime.example.com`, mit Verweis auf einen aus dem Internet erreichbaren Reverse-Proxy oder Load Balancer. Erlauben Sie eingehendes TCP 443 und konfigurieren Sie ein öffentlich vertrauenswürdiges Zertifikat mit vollständiger Kette. Eine private IP, nur intern auflösbares DNS oder die VPN-Verbindung eines Administrators stellen keine Verbindung für Twilio her.
2. Geben Sie diesem Gateway eine Netzwerkroute zum privaten Ingress von OneUptime, direkt oder über Ihr eigenes Site-to-Site-VPN bzw. Ihren Private Link. Erlauben Sie den Upstream-Port des Dienstes. Ein Kubernetes-Dienst vom Typ `ClusterIP` braucht einen erreichbaren Ingress oder eine andere Route vom Gateway. Halten Sie Datenbanken und andere interne Dienste privat.
3. Veröffentlichen Sie nur die Callback-Pfade aus der Tabelle oben, die Sie nutzen. Leiten Sie sie über das Nginx-Gateway von OneUptime weiter, das das externe Präfix `/notification` auf die Anwendung abbildet. Behalten Sie `/api` auf der Route für die Tastaturbestätigung. Erhalten Sie die HTTP-Methode und die Anfragedaten; leiten Sie nicht auf eine andere URL um. Erhalten Sie den öffentlichen `Host` und setzen Sie an Ihrem Proxy vertrauenswürdige Forwarding-Header für den öffentlichen Host und das HTTPS-Schema.
4. Nehmen Sie diese Routen von Browser-SSO, CAPTCHA und Proxy-Anmeldeseiten aus. Lassen Sie die Callback-Authentifizierung von OneUptime eingeschaltet. Beschränken Sie den Zugriff auf den privaten Ursprung auf das Gateway und berechtigte interne Clients.
5. Setzen Sie `HOST=oneuptime.example.com` und `HTTP_PROTOCOL=https` in der `config.env` von Docker Compose oder `host: oneuptime.example.com` und `httpProtocol: https` in den Helm-Values. Übernehmen Sie die Änderung der Installation und warten Sie, bis die Anwendung neu gestartet ist. Diese Einstellungen erzeugen URLs; sie legen weder DNS noch Zertifikate noch Firewall-Regeln an. OneUptime hat keine eigene Einstellung für einen Twilio-Callback-Hostnamen. Wenn sich der Hostname ändert, aktualisieren Sie auch den Webhook der bestehenden Twilio-Telefonnummern.
:::

Das Dashboard kann auf einem privaten Ingress bleiben: Mit Split-DNS lösen Mitarbeitende denselben Hostnamen über das Firmennetz oder das VPN zu diesem Ingress auf, während Twilio ihn zum Gateway auflöst. Stellen Sie auf beiden Wegen ein für diesen Hostnamen gültiges Zertifikat bereit. Die [Einstellungen für den Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access) von OneUptime regeln ausgehende Anfragen an interne Dienste; `ALLOW_PRIVATE_NETWORK_WEBHOOKS` veröffentlicht keinen eingehenden Endpunkt.

### IP-Beschränkungen und Installationen ohne eingehenden Zugriff

Die gewöhnlichen Quelladressen der Webhooks von Twilio ändern sich, verwenden Sie also keine SIP- oder Medien-IP-Bereiche als Allowlist für Callbacks. Berechtigte Twilio-Editionen bieten [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy). Prüfen Sie, ob Ihre Edition berechtigt ist und welche Produkte unterstützt werden, und konfigurieren Sie Ihre Firewall mit den aktuell veröffentlichten Bereichen von Twilio; prüfen Sie die Callbacks auch dann weiter, wenn Sie es nutzen.

> [!WARNING]
> Wenn eine Richtlinie eingehende Verbindungen verbietet, funktionieren das Absetzen von SMS und die einfache Wiedergabe von Sprachnachrichten mit ausgehendem HTTPS. Updates zur SMS-Zustellung, Anrufergebnisse, die Bestätigung per Tastatur und die Weiterleitung eingehender Anrufe funktionieren ohne erreichbare Callbacks nicht. Eine vollständig abgeschottete Installation kann Twilio nicht nutzen.

Für die Entwicklung beschreibt Twilios [Anleitung zum Testen von Webhooks](https://www.twilio.com/docs/usage/webhooks/webhook-testing) die Verwendung eines öffentlichen Tunnels: Leiten Sie ihn an einen Proxy weiter, der nur die nötigen Routen erlaubt, konfigurieren Sie den so entstandenen Hostnamen wie oben und beenden Sie ihn nach dem Test. Auch ein Tunnel öffnet einen eingehenden Zugang.

## 4. Zustellung und Callbacks getrennt testen

:::steps
1. Prüfen Sie von außerhalb Ihres Firmennetzes und VPN, dass der Callback-Hostname zum öffentlichen Gateway auflöst und ein gültiges TLS-Zertifikat bereitstellt. Ein GET im Browser testet diese POST-Callbacks nicht.
2. Verwenden Sie **Test-SMS senden** und **Testanruf senden** an der Twilio-Konfiguration des Projekts. Bestätigen Sie den Empfang auf dem Zieltelefon. Beides erfordert die Berechtigung, Twilio-Konfigurationen hinzuzufügen: **Projektinhaber**, **Projektadministrator** oder **Create Call and SMS** und **Read Call and SMS** in einer benutzerdefinierten Rolle. Eine Person kann 20 Tests pro Stunde senden, Testalarmierungen eingeschlossen.
3. Richten Sie für den Benutzer einen verifizierten SMS- bzw. Anrufkontakt und Benachrichtigungsregeln ein und lösen Sie dann einen kontrollierten Bereitschaftsalarm aus. Drücken Sie 1 und prüfen Sie die Bestätigung in OneUptime. Wenn Sie Richtlinien für eingehende Anrufe nutzen, rufen Sie die konfigurierte Nummer an und prüfen Sie deren Weiterleitung und Anrufprotokoll.
4. Prüfen Sie den Zustellungsstatus der SMS in OneUptime unter [Benachrichtigungsprotokolle](/docs/notifications/notification-logs) und in den Nachrichtenprotokollen von Twilio. Ein angenommener Versand ist kein Beweis für die Zustellung; [Twilio meldet spätere Statusänderungen über Callbacks](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status).
:::

Für das installationsweite Konto wartet die Test-SMS auf der Seite Server-Einrichtung des Admin Dashboards bis zu 20 Sekunden darauf, dass Twilio meldet, wie die SMS endete. Sie meldet dann, dass die SMS zugestellt wurde, oder dass sie es nicht wurde und warum: zum Beispiel den Twilio-Fehler 30034, wenn die sendende Nummer nicht für A2P 10DLC registriert ist, was US-Netzbetreiber verlangen. Meldet Twilio in dieser Zeit nichts, sagt sie wie bisher, dass Twilio die SMS angenommen hat.

Das Admin Dashboard verfolgt außerdem, was die Callbacks von Twilio über die SMS und Anrufe des installationsweiten Kontos melden, nachdem Twilio sie angenommen hat. Es meldet, dass SMS fehlschlagen, wenn fünf davon innerhalb einer Stunde aus einem Grund der sendenden Nummer oder des Kontos unzugestellt enden, etwa 30034, oder wenn sie an drei oder mehr Nummern ohne klaren Grund unzugestellt enden. Der Grund nennt den Fehlercode von Twilio und was er bedeutet: Für 30034 registrieren Sie die sendende Nummer in der Twilio Console für A2P 10DLC. Ein einzelnes Telefon, das ausgeschaltet ist oder keine SMS empfangen kann, zählt nicht. SMS gelten wieder als funktionierend, sobald eine SMS von dieser Nummer zugestellt wird: SMS, die Twilio weiter annimmt, beenden das nicht. Haben die Netzbetreiber am Ziel sie abgelehnt, wie bei 30034, muss die zugestellte SMS an eine Nummer mit derselben Ländervorwahl gehen, etwa +1 für die USA und Kanada: Eine in ein anderes Land zugestellte SMS beendet das nicht. SMS und Anrufe über die eigene Twilio-Konfiguration eines Projekts ändern nie, was das Admin Dashboard meldet. Einmal am Tag und innerhalb von fünf Minuten nach dem Speichern der Einstellungen liest OneUptime außerdem das installationsweite Konto bei Twilio aus, ohne etwas zu senden. Lehnt Twilio dessen Account SID und Auth Token ab (Twilio-Fehler 20003) oder meldet, dass das Konto gesperrt oder geschlossen ist, gelten SMS und Anrufe mit den Worten von Twilio als fehlschlagend, bis eine spätere Prüfung oder SMS durchgeht, und die Seite Server-Einrichtung sagt, wann die Zugangsdaten zuletzt geprüft wurden.

| Symptom | Wo Sie nachsehen |
| --- | --- |
| Nichts wird gesendet | Zugangsdaten, die Funktionen der Nummer, Einschränkungen des Kontos und die ausgehende Verbindung. |
| Twilio lehnt SMS mit dem Fehler 21606 ab | Die Nummer kann keine SMS senden. Fügen Sie unter **Twilio-SMS-Rufnummern** eine hinzu, die es kann: siehe [Getrennte Nummern für Anrufe und SMS](#getrennte-nummern-für-anrufe-und-sms). |
| Anrufe oder SMS gehen über ein anderes Konto als das des Projekts | Keine Konfiguration ist der Projektstandard für sie: Die Spalte **Projektstandard** zeigt, wofür jede Konfiguration der Standard ist. Siehe [Ein Konto nur für SMS oder nur für Anrufe](#ein-konto-nur-für-sms-oder-nur-für-anrufe). |
| Die SMS oder der Anruf kommt an, aber Status oder Bestätigung werden nicht aktualisiert | Die Callback-URL und die Logs des öffentlichen Ingress. Twilios [Hinweise zu HTTP-Abruffehlern](https://www.twilio.com/docs/api/errors/11200) helfen bei unerreichbaren Callbacks, TLS-Problemen und HTTP-Fehlern. Ein 403 bedeutet, dass OneUptime den Callback abgelehnt hat: Das Log des Servers nennt den Grund in einer Zeile, deren Meldung mit `Twilio callback refused` beginnt, höchstens einmal pro Minute für jede Art von Callback. OneUptime-Zustand im Admin Dashboard meldet, wenn Callbacks abgewiesen werden oder nicht ankommen. |

Ein erfolgreicher Testanruf allein beweist nicht, dass Callbacks erreichbar sind.

### Wenn die Konfiguration eines Projekts nicht mehr sendet

SMS und Anrufe an die Mitglieder eines Projekts laufen über seine Standardkonfiguration und weichen nie auf das installationsweite Konto aus. Eine Konfiguration, deren Twilio-Konto sie ablehnt, etwa nachdem ihr **Auth Token** rotiert oder das Konto gesperrt wurde, hält sie daher auf. OneUptime merkt sich, wie die über jede Projektkonfiguration gesendeten Nachrichten verlaufen sind, und meldet, wenn sie nicht mehr funktioniert:

- Die Spalte **Status** der Tabelle **Twilio-Konfiguration** zeigt **Fehlerhaft**, seit wann und was nicht mehr geht: SMS, Anrufe oder beides. Bei einem Twilio-Fehler, den OneUptime kennt, sagt sie, was der Fehler bedeutet und was zu tun ist, und die eigenen Worte und der Fehlercode von Twilio stehen unter **Details**. Nur ein **Projektinhaber**, ein **Projektadministrator** oder jemand mit **Read Call and SMS** in einer benutzerdefinierten Rolle sieht die Spalte.
- **Einrichtungsstatus** führt die Konfiguration unter **Alarmierungen kommen nicht an** auf, und **Twilio-Konfiguration öffnen** öffnet ihre Tabelle.
- Die Projektinhaber erhalten jedes Mal, wenn sie zu scheitern beginnt, eine E-Mail.
- Die Bereiche, die anzeigen, ob Alarmierungen die Mitglieder des Projekts per SMS oder Anruf erreichen können, etwa die geführte Einrichtung des Bereitschaftsdienstes, zeigen, dass sie es nicht können, auch auf OneUptime Cloud.

Die Ablehnung eines einzelnen Empfängers, etwa einer Nummer, die nicht existiert (Twilio-Fehler 21211), sagt nichts über die Konfiguration und lässt sie, wie sie ist. Bittet Twilio darum, langsamer zu senden, tritt ein Fehler auf der Seite von Twilio auf oder antwortet Twilio gar nicht, wird sie erst als fehlerhaft markiert, wenn das 15 Minuten angedauert hat. Die nächste SMS oder der nächste Anruf, der über sie hinausgeht, ein Test eingeschlossen, hebt all das auf, ebenso das Speichern ihres Kontos, ihres Auth Tokens, ihrer Nummern oder dessen, wofür sie verwendet wird.

## 5. Telefonnummern der Teammitglieder verifizieren

Wenn Sie eine Telefonnummer für SMS oder Anrufe hinzufügen, wird ihr Verifizierungscode sofort gesendet, und der Dialog zur Verifizierung öffnet sich. Er zeigt, wann der Code gesendet wurde und bis wann er gilt, und sendet auf Wunsch einen neuen Code, höchstens einmal pro Minute. Vor dem Verifizieren muss nichts erneut gesendet werden.

Wenn kein Code gesendet werden kann, sagt der Dialog, warum, statt zu behaupten, einer sei gesendet worden: zum Beispiel, dass kein Twilio-Konto eingerichtet ist, solange es weder eine Standardkonfiguration des Projekts noch die installationsweite Konfiguration oben gibt. Eine Nummer, deren erster Code nicht gesendet werden kann, wird nicht hinzugefügt, und das Formular nennt den Grund, etwa dass Twilio ein Zielland ablehnt.

Eine für SMS verifizierte Nummer ist auch für Anrufe verifiziert, ohne zweiten Code. Die Verifizierung per Anruf verifiziert keine SMS, weil eine Nummer, die Anrufe annimmt, etwa ein Festnetzanschluss, nicht immer Textnachrichten empfangen kann. Nimmt Twilio einen Code an, der nie ankommt, zeigt das SMS-Protokoll des Projekts seinen Zustellungsstatus.

Die SMS mit dem Code ist, wie der Anruf, in der Sprache, in der die Person OneUptime nutzt, mit dem Code an ihrem Ende in einfachen Ziffern. Sie passt in jeder Sprache in eine einzige SMS: Eine in lateinischen Buchstaben geschriebene geht im GSM-7-Alphabet hinaus, daher entfallen einige Akzente, etwa das ó des Spanischen, und eine in einer anderen Schrift, etwa Russisch oder Japanisch, in Unicode.

Ein Master-Administrator kann erlauben, dass ein Alarm eine Nummer für SMS oder Anrufe erreicht, die ein **Projektinhaber** oder **Projektadministrator** für ein Teammitglied hinzugefügt hat, bevor ihr Inhaber sie verifiziert: Schalten Sie **Alarmierung von durch Administratoren hinzugefügten Telefonnummern vor Verifizierung erlauben** in der Karte **Verifizierung von durch Administratoren hinzugefügten Telefonnummern** in **Weitere Einstellungen** unter **Admin Dashboard > Einstellungen > Anrufe und SMS** ein. An eine solche Nummer wird dann beim Hinzufügen kein Code gesendet, und auf der Seite Wie ich erreichbar bin der Person kann sie ohne Warten auf einem Schritt stehen, als nicht verifiziert markiert, bis die Person sie verifiziert: siehe [Regeln eines Teammitglieds](/docs/notifications/on-call-rules#regeln-eines-teammitglieds). Der Schalter ist anfangs aus, und solange er aus ist, erreicht ein Alarm eine Nummer erst, wenn ihr Inhaber sie verifiziert hat. OneUptime Cloud bietet das nicht an.

## Nächste Schritte

:::cards
- [Richtlinie für eingehende Anrufe](/docs/on-call/incoming-call-policy): Anrufende über eine Twilio-Nummer zu Ihren Bereitschaftsingenieuren durchstellen.
- [Eskalationsregeln](/docs/on-call/escalation-rules): Festlegen, wer auf jeder Stufe benachrichtigt wird, per SMS, Anruf oder jede andere Methode.
- [SMS- und Anruf-Gateway](/docs/self-hosted/sms-and-call-gateway): SMS und Anrufe über Ihren eigenen Anbieter statt über Twilio senden.
- [SMTP](/docs/emails/smtp): E-Mails ebenfalls über Ihren eigenen Mailserver senden.
- [Zugriff auf private Netzwerke](/docs/self-hosted/private-network-access): Workflows und Webhooks interne Werkzeuge erreichen lassen.
- [Metriken zur Benachrichtigungszustellung](/docs/self-hosted/notification-delivery-metrics): Messen, wie viele SMS und Anrufe Twilio und das Telefon erreichen.
:::

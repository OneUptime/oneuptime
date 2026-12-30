# Varslingslogger

Varslingslogger viser hver melding OneUptime har sendt for prosjektet ditt, med én fane per kanal, og hva som ble av hver: om den gikk ut, om den kom frem og, hvis ikke, hvorfor. Åpne dem under **Prosjektinnstillinger → Varslinger → Varslingslogger**, eller under **Varslingslogger** på en hendelse, et varsel, en vedlikeholdshendelse, en statusside eller en vaktpolicy, for det som ble sendt om den. I meldingen om en tilkalling står `[link]` i stedet for lenkene som bekrefter og eskalerer den: de er bare for personen den ble sendt til.

:::cards
- [Slik leser du en status](#slik-leser-du-en-status): Fargen viser hvor meldingen er, og peker du på den, sier den hva den betyr.
- [SMS](#sms): Sender, så Sendt, så Levert, slik operatøren melder det.
- [Anrop](#anrop): Ringer, og så hvordan anropet endte.
- [WhatsApp og Telegram](#whatsapp-og-telegram): Hva hver app melder etter at den har tatt imot en melding.
- [E-post, push, webhooks og arbeidsområder](#e-post-push-webhooks-og-arbeidsområder): Suksess, eller Feil og hvorfor, og om en e-post ble returnert.
- [Når en SMS blir stående på Sendt](#når-en-sms-blir-stående-på-sendt): Operatører som aldri melder tilbake, og meldinger som aldri kommer frem.
:::

## Slik leser du en status

Hver status er et merke der fargen viser hvor meldingen er:

| Farge | Hvor meldingen er |
| --- | --- |
| Grå | Overlevert, eller holdt tilbake til en oppsummering, og ingenting har kommet tilbake ennå, som **Sender**. |
| Blå | Leverandøren har den og skal ennå si hvordan det endte, som **Sendt** for en SMS eller **Ringer** for et anrop. |
| Grønn | Den nådde personen, som **Levert**, eller dette er den siste statusen den får. |
| Gul | Den nådde telefonen og ingen svarte, som **Tapt anrop**, den gikk ut med en advarsel, eller den ble holdt tilbake og var så ikke lenger nødvendig. |
| Rød | Den nådde ikke personen, som **Ikke levert**, **Mislyktes**, **Feil** eller **For lav saldo**. |

Pek på en status, trykk på den, eller gå til den med Tab-tasten, så sier den hva den betyr og hva som kommer etterpå. **Vis statusmelding** i radens meny viser hva leverandøren svarte, som meldingens ID eller hvorfor den mislyktes. Filteret **Status** på hver fane viser hver status fanen kan vise, i den rekkefølgen en melding går gjennom dem. Fanene for SMS, anrop, WhatsApp, Telegram og webhooks kan også vise kolonnen **Forsøk**: hvor mange forsøk det tok å levere meldingen fra seg. Et forsøk som aldri nådde leverandøren, fordi navnet ikke kunne slås opp eller leverandøren avviste tilkoblingen, gjøres på nytt et sekund eller to senere. Et forsøk som kan ha nådd den, gjøres aldri på nytt, så ingen melding sendes to ganger.

Kortet **Hvem fikk beskjed** i oversikten for en hendelse eller et varsel, resultatet av et testoppkall og dine **Vaktlogger** viser statusen til hver melding på samme måte, i de samme fargene: Et anrop som fortsatt ringer, står også der som **Ringer**, aldri som **Sendt**, en SMS som operatøren har levert, står som **Levert**, og en WhatsApp-melding som er åpnet, står som **Lest**. Under en melding som mislyktes eller ikke ble besvart, forteller kortet "Hvem fikk beskjed" og resultatet av et testoppkall på språket ditt hvorfor: hva feilkoden betyr og hva du kan gjøre, med koden lenket til Twilios side, eller hvordan anropet endte.

## SMS

```mermaid title="Statusene til en SMS, fra OneUptime til telefonen"
flowchart TB
    sending["Sender:<br/>på vei<br/>til operatøren"] --> sent["Sendt:<br/>operatøren har den"]
    sent --> delivered["Levert:<br/>den nådde telefonen"]
    sent --> undelivered["Ikke levert:<br/>operatøren kunne<br/>ikke levere den"]
    sending --> failed["Mislyktes:<br/>den kunne ikke<br/>sendes"]
```

| Status | Hva det betyr |
| --- | --- |
| **Sender** | OneUptime har gitt SMS-en til Twilio, som sender den videre til operatøren. |
| **Sendt** | Operatøren har godtatt SMS-en. Den går til **Levert** eller **Ikke levert** så snart operatøren melder tilbake. |
| **Levert** | Operatøren har bekreftet at SMS-en nådde telefonen. Det er den siste statusen for en SMS som kom frem. |
| **Ikke levert** | Operatøren kunne ikke levere den. **Feilkode** forteller hvorfor, og hva koden betyr. |
| **Mislyktes** | Twilio kunne ikke sende den. **Feilkode** forteller hvorfor. |
| **Feil** | Den ble ikke sendt, for eksempel fordi SMS er slått av for prosjektet, eller fordi Twilio avviste nummeret. **Vis statusmelding** forteller hvorfor. |
| **For lav saldo** | Den ble ikke sendt: Prosjektets saldo var for lav til å betale for den. |
| **Suksess** | Den ble sendt før OneUptime fulgte leveringen, og Twilio godtok den. |
| **Holdt tilbake** | Personen hadde nådd prosjektets [grense](/docs/on-call/policies#begrens-sms-er-og-anrop-i-en-storm-av-varsler), så meldingen ble ikke sendt for seg selv. Én oppsummering sendes i stedet for alle som holdes tilbake: **Vis statusmelding** forteller når. |
| **Sendt i oppsummering** | Meldingen ble holdt tilbake, og én oppsummering fortalte personen om alle som ble det. **Vis statusmelding** forteller når. |
| **Hoppet over** | Meldingen ble holdt tilbake, og ingen oppsummering trengte å fortelle om den: Ingen trengte den lenger, eller selve tilkallingen ble sendt i stedet. |

En SMS som serverens egen SMS- og anropsgateway tok imot, blir stående på **Sendt**, i grønt: Gatewayen melder ikke om levering, så det er dens siste status.

Twilio melder hver endring til OneUptime så snart den skjer, signert med auth-tokenet til kontoen SMS-en gikk ut fra, og OneUptime avviser enhver melding som ikke kommer fra Twilio. Derfor må Twilio kunne nå serveren din: se [Twilio-integrasjon](/docs/self-hosted/twilio-integration).

### Feilkoder

Hver kode under **Feilkode** åpner Twilios side om koden, som viser hva som kan forårsake den. Under kodene en SMS oftest mislykkes med, forteller loggen på én linje hva de betyr, og kortet "Hvem fikk beskjed" og resultatet av et testoppkall forteller også hva du kan gjøre:

| Kode | Hva det betyr | Hva du kan gjøre |
| --- | --- | --- |
| `20003` | Twilio godtok ikke påloggingsinformasjonen til kontoen. | Sjekk konto-SID og autentiseringstoken for Twilio-kontoen som ble brukt til sendingen. |
| `21211` | Nummeret er ikke et gyldig telefonnummer. | Sjekk nummeret med landskode under varslingsmetodene til mottakeren. |
| `21408` | Twilio-kontoen har ikke lov til å sende SMS til dette landet. | Tillat SMS til dette landet i de geografiske tillatelsene til Twilio-kontoen. |
| `21606` | Avsendernummeret kan ikke sende SMS for denne Twilio-kontoen. | Send fra et nummer på Twilio-kontoen som kan sende SMS. |
| `21608` | En Twilio-prøvekonto kan bare sende til numre som er verifisert i den. | Verifiser nummeret i Twilio-kontoen, eller oppgrader kontoen. |
| `21610` | Mottakeren svarte STOP, så Twilio sender ikke lenger SMS til vedkommende fra dette nummeret. | Mottakeren kan svare START til avsendernummeret for å få SMS fra det igjen. |
| `21612` | Avsendernummeret kan ikke nå dette nummeret. | Send fra et nummer som kan nå dette nummeret, for eksempel et fra samme land. |
| `21614` | Nummeret er ikke et mobilnummer, men for eksempel en fasttelefon. | Bruk et mobilnummer for SMS, eller ring mottakeren. |
| `30001` | For mange SMS-er ble sendt på én gang, og køen hos Twilio ble overfylt. | Prøv igjen om litt, eller send færre SMS-er om gangen. |
| `30002` | Twilio-kontoen ble suspendert før SMS-en gikk ut. | Be Twilio om å gjenopprette kontoen. |
| `30003` | Telefonen er avslått eller utenfor dekning. | Nå mottakeren på en annen måte, eller prøv igjen når telefonen er slått på igjen. |
| `30004` | Nummeret er blokkert fra å motta SMS-en. | Be mottakeren om å oppheve blokkeringen av avsendernummeret, eller nå vedkommende på en annen måte. |
| `30005` | Nummeret er ukjent og finnes kanskje ikke lenger. | Sjekk nummeret under varslingsmetodene til mottakeren. |
| `30006` | Nummeret kan ikke motta SMS, for eksempel fordi det er en fasttelefon. | Bruk et mobilnummer for SMS, eller ring mottakeren. |
| `30007` | Twilio eller operatøren filtrerte SMS-en som spam. | Registrer avsendernummeret hos Twilio for landet det sender til, så operatørene stoler på det. |
| `30008` | Operatøren kunne ikke levere SMS-en og sa ikke hvorfor. | Prøv igjen. Hvis det fortsetter å feile, kontakt Twilio-support. |
| `30032` | Det avsendende gratisnummeret er ikke verifisert ennå. | Verifiser gratisnummeret i Twilio-konsollen. |
| `30034` | Avsendernummeret er ikke registrert for A2P 10DLC, som operatører i USA krever. | Registrer avsendernummeret for A2P 10DLC i Twilio-konsollen. |

En kode som ikke er Twilios, som HTTP-statusen SMS- og anropsgatewayen din svarte med, vises som den er.

## Anrop

| Status | Hva det betyr |
| --- | --- |
| **Ringer** | Leverandøren har ringt opp. Dette endres så snart leverandøren melder hvordan anropet endte. |
| **Suksess** | Anropet ble besvart, og **Vis statusmelding** forteller hvor lenge det varte. Et anrop som serverens egen SMS- og anropsgateway tok imot, er **Suksess** så snart gatewayen godtar det, med mindre gatewayen melder hvordan anrop ender. |
| **Tapt anrop** | Anropet ringte ut: Ingen svarte. |
| **Opptatt** | Linjen var opptatt, eller anropet ble avvist. |
| **Talepost** | Talepost svarte på et vaktanrop. **Vis statusmelding** forteller om det ble lagt igjen en beskjed. |
| **Feil** | Anropet kunne ikke utføres eller kobles til. |
| **For lav saldo** | Det ble ikke utført: Prosjektets saldo var for lav til å betale for det. |
| **Holdt tilbake** | Personen hadde nådd prosjektets [grense](/docs/on-call/policies#begrens-sms-er-og-anrop-i-en-storm-av-varsler), så anropet ble ikke utført for seg selv. Én oppsummering sendes i stedet for alle som holdes tilbake: **Vis statusmelding** forteller når. |
| **Sendt i oppsummering** | Anropet ble holdt tilbake, og én oppsummering fortalte personen om alle som ble det. **Vis statusmelding** forteller når. |
| **Hoppet over** | Anropet ble holdt tilbake, og ingen oppsummering trengte å fortelle om det: Ingen trengte det lenger, eller selve tilkallingen ble sendt i stedet. |

## WhatsApp og Telegram

En WhatsApp-melding er **I kø** mens OneUptime overleverer den, **Sendt** så snart WhatsApp godtar den, **Levert** så snart den når telefonen, og **Lest** så snart den åpnes, hvis personen deler lesebekreftelser. **Mislyktes** er en melding WhatsApp ikke kunne levere, og **Advarsel** en den sendte med en advarsel: **Vis statusmelding** forteller hva WhatsApp meldte. **Feil** og **For lav saldo** betyr at den ikke ble sendt, slik som for en SMS.

Telegram melder ingenting etter at det har tatt imot en melding, så **Sendt** er grønn for en Telegram-melding: Telegram har lagt den i chatten, og det er dens siste status.

## E-post, push, webhooks og arbeidsområder

Disse fanene viser **Suksess** eller **Feil**, og en e-post kan si mer, som nedenfor. **Suksess** betyr at e-postserveren har godtatt e-posten, push-tjenesten varslingen, webhookens adresse har svart at den tok imot forespørselen, eller arbeidsområdet har gjort det som ble bedt om, og en push-varsling går til **Feil** hvis push-tjenesten senere melder at den ikke ble levert.

Der serveren leser returnerte e-poster og spamklager fra e-posttjenesten sin (se [Les returnerte e-poster og spamklager](/docs/emails/email-providers#les-returnerte-e-poster-og-spamklager)), går en e-post som ble sendt gjennom serverens egne innstillinger, videre fra **Suksess**: til **Levert** når mottakerens e-postserver tar imot den, til **Returnert** hvis den serveren avviste den for godt, eller til **Merket som spam** hvis mottakeren merket den slik. En e-post som e-posttjenesten ikke sendte, eller sluttet å prøve å levere, går til **Feil**. Andre steder, og for en e-post sendt gjennom prosjektets egen e-postserver, er **Suksess** den siste statusen.

**Vis statusmelding** forteller hvorfor en melding er **Feil** eller **Returnert**, slik **Årsak** gjør på fanen **Arbeidsområde**.

## Når en SMS blir stående på Sendt

**Sendt** betyr at operatøren har SMS-en og ennå ikke har meldt tilbake. De fleste operatører melder tilbake innen sekunder eller minutter, men noen gjør det aldri: Da holder også Twilio SMS-en på `sent`, slik meldingsloggene viser, og OneUptime kan ikke vite om den kom frem.

En SMS som blir stående på **Sender**, er noe annet: Meldingene fra Twilio når ikke frem til OneUptime. Sjekk at Twilio kan nå serveren din, og se i serverens logg etter linjer som begynner med `Twilio callback refused`: se [Twilio-integrasjon](/docs/self-hosted/twilio-integration).

## Neste steg

:::cards
- [Twilio-integrasjon](/docs/self-hosted/twilio-integration): Koble til Twilio, og la leveringsmeldingene nå frem til OneUptime.
- [SMS- og anropsgateway](/docs/self-hosted/sms-and-call-gateway): Send SMS og anrop gjennom en egen gateway.
- [Målinger for varslingslevering](/docs/self-hosted/notification-delivery-metrics): Tell hva som ble levert i hele installasjonen.
:::

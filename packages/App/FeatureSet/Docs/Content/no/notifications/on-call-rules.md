# Slik når man meg

Vaktreglene dine avgjør hvordan en tilkalling når deg: hvilke av varselmetodene dine OneUptime prøver, og hvor lenge etter at tilkallingen startet. Hver type tilkalling har egne regler, ett sett per alvorlighetsgrad, så en kritisk hendelse kan ringe deg med en gang mens et lavt varsel venter på en e-post. Du setter dem opp under **Brukerinnstillinger → Slik når man meg**.

> [!NOTE]
> Disse reglene er bare dine. **Vaktregler** under **Hendelser → Regler** og **Varsler → Regler** er noe annet: de avgjør hvilke vaktpolicyer en ny hendelse eller et nytt varsel kjører.

:::cards
- [Slik når en tilkalling deg](#slik-når-en-tilkalling-deg): Reglene dine for én tilkalling, steg for steg.
- [Én rekkefølge for alt](#én-rekkefølge-for-alt): Trinnene hvert oppkall prøver, satt opp én gang.
- [Reglene du starter med](#reglene-du-starter-med): Hva hver verifisert metode legger til, og hvordan du kutter ned.
- [Legg til en regel](#legg-til-en-regel): En metode og en ventetid for én alvorlighetsgrad.
- [Push-regler](#push-regler): Bryt gjennom lydløs, og gjenta til noen bekrefter.
:::

## Slik når en tilkalling deg

En vaktpolicy tilkaller deg når en av eskaleringsreglene dens nevner deg, et team du er med i, eller en vaktplan der du har vakt. OneUptime går da gjennom reglene dine for den typen tilkalling og dens alvorlighetsgrad: hver regel utløses via sin egen metode når ventetiden er over, regnet fra tilkallingens start. Å bekrefte hendelsen eller varselet, fra en hvilken som helst melding eller i OneUptime, stopper hver regel som ikke er utløst ennå.

```mermaid title="Én kritisk tilkalling, tre regler, til du bekrefter"
flowchart TB
    page["En kritisk hendelse<br/>tilkaller deg"] --> first["Med en gang:<br/>push-varsling"]
    first --> second["Etter 5 minutter:<br/>SMS"]
    second --> third["Etter 10 minutter:<br/>telefonanrop"]
    ack["Du bekrefter"] -.->|"stopper resten"| third
```

De fleste meldinger kan bekrefte tilkallingen: e-post, SMS og meldinger i WhatsApp, Telegram, Slack, Microsoft Teams og Mattermost har en bekreftelseslenke, og et anrop ber deg trykke 1. Kan du ikke ta en tilkalling, kan du eskalere den fra de samme meldingene, og et anrop ber deg trykke 2: policyen varsler neste nivå med en gang, og du blir ikke varslet om det igjen. Se [Eskaler en varsling](/docs/on-call/escalation-rules#eskaler-en-varsling). Hver tilkalling du får, står under **Brukerinnstillinger → Tilkallinger og anrop → Vaktlogger**, der **Vis tidslinje** viser hver sendte melding og hva som ble av den, slik varslingsloggen sier det: **Levert** for en SMS som operatøren har levert, **Lest** for en WhatsApp-melding du har åpnet, og **Ringer** mens et anrop fortsatt ringer.

I en storm av varsler kan prosjektet ditt holde SMS-er og anrop tilbake når du har fått så mange som det tillater, og sende deg én oppsummering i stedet: se [Begrens SMS-er og anrop i en storm av varsler](/docs/on-call/policies#begrens-sms-er-og-anrop-i-en-storm-av-varsler).

### Hva et anrop sier

Et anrop sier hvem det er fra, hva som har skjedd, hvor alvorlig det er og hvilket nummer det har, deretter hvilken tast som gjør hva, og til slutt tittelen. Du kan trykke på en tast når som helst, også mens anropet fortsatt snakker. Trykker du ikke på noen, sier anropet detaljene og tastene én gang til, venter i 10 sekunder og legger på, og tilkallingen forblir ubekreftet:

```text
This is a call from Acme Production.
A new Critical Incident has been created: I N C 42.
Press 1 to acknowledge, or 2 to escalate.
Checkout API is down for customers in Europe.
(5 seconds)
A new Critical Incident has been created: I N C 42.
Checkout API is down for customers in Europe.
Press 1 to acknowledge, or 2 to escalate.
(10 seconds)
You did not press a key, so this incident is not acknowledged. Good bye.
```

Trykker du på en tast anropet ikke tilbød, for eksempel 3, # eller *, sier anropet "That key does nothing." og ber om en tast på nytt. Det spør på nytt høyst to ganger, like mange ganger som det sier tastene når du ikke trykker på noen; etter det avslutter et trykk på feil tast anropet, og tilkallingen forblir ubekreftet. Tastene 1 og 2 virker som de alltid har gjort. Et anrop gjennom deres egen [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) tilbyr også 3, som løser det tilkallingen handler om.

Anropet nevner prosjektet ditt. Et anrop som ikke hører til et prosjekt, for eksempel en verifiseringskode, nevner OneUptime eller navnet den selvhostede installasjonen din bruker. En tittel på mer enn omtrent 100 tegn kortes ned etter et helt ord, og OneUptime tar vare på hele tittelen. Bokstavene i et nummer som `INC-42` sies én om gangen, slik at stemmen aldri leser dem som et ord.

En Prosjekteier eller Prosjektadministrator kan velge hva anrop sier i stedet for tittelen, i **Melding for anrop**, sammenfoldet under **Flere innstillinger** på **Prosjektinnstillinger → Varslinger → Varslingskanaler**. En melding kan si hendelsens eller varselets `{{title}}`, `{{severity}}`, `{{resourcesAffected}}`, `{{state}}`, `{{number}}` og `{{description}}`: med `{{severity}} on {{resourcesAffected}}. {{title}}.` sier anropet ovenfor "Critical Incident on Checkout API, payments-db. Checkout API is down for customers in Europe." etter tastene, og igjen sammen med dem. Resten av anropet, fra hvem det er fra til tastene og avskjeden, forblir OneUptimes, på anropets språk; meldingen sies slik du skriver den. En setning som nevner noe hendelsen eller varselet ikke har, for eksempel en beskrivelse, hoppes over, og er det ingenting igjen å si, sier anropet tittelen. Et anrop sier opptil 150 tegn av meldingen og 100 av hver enkelt verdi, kortet ned etter et helt ord, og utelater nettadresser. Kortet viser anropet for en eksempelhendelse mens du skriver. Gjennom API-et er meldingen prosjektets `callMessageTemplate`.

Et anrop er på språket du bruker OneUptime på når Twilio-kontoen det går ut gjennom, bruker en av OneUptimes stemmer: alt det sier, svarene på tastene dine medregnet, med en stemme på språket ditt, en kvinnestemme hvis kontoens stemme er en kvinnestemme, og en mannsstemme hvis den er en mannsstemme. Tastene er de samme: 1 for å bekrefte, 2 for å eskalere. Et anrop gjennom en konto som beholder standardstemmen sin, er på engelsk, og det samme er et anrop til noen som bruker OneUptime på persisk, som ingen stemme snakker: se [Stemmen anropene bruker](/docs/self-hosted/twilio-integration#stemmen-anropene-bruker).

Anropet som verifiserer telefonnummeret ditt, er også på språket ditt: det sier koden sin ett siffer om gangen, med en pause mellom sifrene, tre ganger. Det samme gjelder SMS-en med verifiseringskoden din: koden står til slutt som vanlige sifre, og den får plass i én SMS uansett språk. Et anrop gjennom installasjonens egen [SMS- og anropsgateway](/docs/self-hosted/sms-and-call-gateway) får ordene sine på språket ditt, og gatewayen velger stemmen.

## Én rekkefølge for alt

**Brukerinnstillinger → Slik når man meg** åpner med rekkefølgen din: nummererte trinn som hvert oppkall prøver etter tur, for hendelser, varsler og episoder av enhver alvorlighetsgrad. Hvert trinn er et tidspunkt, for eksempel med en gang eller etter 5 minutter, med metodene som sendes samtidig da. Et senere trinn sendes bare hvis ingen har bekreftet oppkallet innen da.

:::steps
### Legg til en måte å nå deg på

Klikk på **Legg til** ved et trinn for å sende en av de verifiserte metodene dine på trinnets tidspunkt, eller på **Legg til trinn** for å starte et nytt trinn etter det siste. Et nummer eller en adresse som fortsatt venter på koden, står under **Ikke verifisert ennå**, med **Verifiser**. Et nummer for SMS eller telefonsamtaler som en administrator har lagt til for deg, kan komme på et trinn før du verifiserer det, merket **Ikke bekreftet**, hvis serveren din tillater det: se [Reglene til en kollega](#reglene-til-en-kollega). Uten å forlate siden sender **Legg til telefonen din** under trinnene en kode til nummeret ditt, og når det er verifisert, tilkaller nummeret deg via SMS og telefonsamtale; **Bruk denne nettleseren** og **Hent appen** legger til push på samme måte.

### Velg når den brukes

Klikk på tidspunktet til et trinn, for eksempel **Med en gang**, og velg et annet, opptil en time: hele trinnet flyttes. Et push-trinn sier også hvordan det høres ut og om det gjentas: se [Push-regler](#push-regler).

### Lagre den

Klikk på **Lagre endringer**, som vises så snart noe er endret. Det skriver de samme reglene i hvert kort på hver fane: reglene du ville lagt til hvert kort for hånd.
:::

**Test oppkallene dine**, nederst på siden, sender deg et testoppkall gjennom dem. Under **Alvorlighetsgrad** velger du hvilke av dem du vil teste: reglene for hendelser, hendelsesepisoder, varsler eller varselepisoder med en bestemt alvorlighetsgrad.

Når serveren din ikke kan sende e-post, SMS eller telefonanrop akkurat nå, er et trinn av den typen merket **Sendes ikke akkurat nå**, og siden sier én gang hvem som kan sette det opp.

Når en alvorlighetsgrad fortjener noe annet, åpner **Annerledes for noen alvorlighetsgrader**, knappen ved siden av tittelen, fanene og kortene som beskrives nedenfor. Et kort som avviker fra rekkefølgen din, er merket **Avviker fra rekkefølgen**. Siden åpner fortsatt på trinnene dine og viser under dem hvert kort som avviker, og hva det gjør i stedet. **Lagre endringer** lar disse kortene være som de er; **Bruk denne rekkefølgen for alle alvorlighetsgrader**, sist i listen, gir dem også rekkefølgen din, etter å ha nevnt kortene som mister avviket sitt. En alvorlighetsgrad prosjektet ditt har arkivert, beholder sine egne regler.

En vaktpolicy bestemmer hvem som kalles opp og når neste nivå kommer. Hvordan du nås, er denne rekkefølgen, for hver policy som kaller deg opp.

## De fire fanene

**Brukerinnstillinger → Slik når man meg** har en fane for hver type tilkalling. Hver fane har et kort per alvorlighetsgrad, med navnet og fargen prosjektet ditt har gitt den:

| Fane | Tilkallinger for | Kort for |
| --- | --- | --- |
| **Hendelser** | Hendelser | Alvorlighetsgrader for hendelser |
| **Hendelsesepisoder** | Episoder som samler hendelser | Alvorlighetsgrader for hendelser |
| **Varsler** | Varsler | Alvorlighetsgrader for varsler |
| **Varselsepisoder** | Episoder som samler varsler | Alvorlighetsgrader for varsler |

En episode tilkaller deg gjennom sine egne vaktpolicyer, atskilt fra hendelsene eller varslene i den, så reglene dens har sin egen fane. Sidens adresse angir den åpne fanen, for eksempel `/dashboard/{projectId}/user-settings/on-call-rules?type=alerts`; de andre verdiene er `incident-episodes` og `alert-episodes`, og uten `type` åpner siden på **Hendelser**.

En alvorlighetsgrad som prosjektet ditt har arkivert, kommer etter de andre, merket **Arkivert**, så lenge du har regler for den: Hendelser og varsler som fortsatt har den, varsler deg etter dem. Du kan endre eller fjerne de reglene, men ikke legge til nye.

## Reglene du starter med

Hver metode du verifiserer, får en regel på hvert kort på hver fane, sendt så snart du blir tilkalt. Påloggings-e-posten din har dem fra dagen du ble medlem, slik at en tilkalling alltid når deg. Verifiser et telefonnummer for SMS, så sender hver tilkalling deg også en SMS. En alvorlighetsgrad du har slått av med vilje, forblir slått av. Når prosjektet ditt har en standardrekkefølge, følger en metode du verifiserer den i stedet: se [Standardrekkefølgen](#standardrekkefølgen).

Det er en trygg start, og som regel for mye. Kutt det ned til det hver alvorlighetsgrad fortjener:

| Alvorlighetsgrad | Et fornuftig sett |
| --- | --- |
| Kritisk | Push med en gang, et anrop etter 5 minutter |
| Alvorlig | Push med en gang, en SMS etter 10 minutter |
| Mindre eller lav | En e-post med en gang |

Dine egne regler har ingen stilletimer: hold lave alvorlighetsgrader på e-post, eller på en push-regel satt til **Normal**, så de aldri vekker deg. For å la tilkallingen for en lav alvorlighetsgrad vente på arbeidstiden for alle, setter du vaktregelen som tilkaller, til **Bare i arbeidstiden**: se [Vaktregler](/docs/alerts/settings#vaktregler).

## Standardrekkefølgen

Et prosjekt kan ha en standardrekkefølge: hvordan et medlem tilkalles når det verifiserer en måte å bli nådd på. En Prosjekteier eller Prosjektadministrator angir den i **Standardrekkefølge for nye medlemmer**, sammenfoldet under **Flere innstillinger** på **Prosjektinnstillinger → Varslinger → Varslingskanaler**, med kanaler i stedet for noens egne enheter: for eksempel push med en gang og en telefonsamtale etter 5 minutter.

Med en standardrekkefølge får en metode du verifiserer, en regel ved hvert av kanalens trinn, på hvert kort på hver fane, og en kanal som rekkefølgen utelater, får ingen. Regler du allerede har, endres aldri, og en tilkalling som ikke finner noen regel, faller fortsatt tilbake på de verifiserte metodene dine.

For å gi den til medlemmer som allerede har regler, bruker en administrator **Bruk standardrekkefølge** på siden Beredskap: se [Bruk standardrekkefølgen](/docs/on-call/readiness#bruk-standardrekkefølgen). Hver av dem får én e-post.

For å følge den selv klikker du på **Start fra prosjektets standardrekkefølge**, ved siden av **Annerledes for noen alvorlighetsgrader**. Trinnene dine blir standardens, med dine egne verifiserte metoder, eller et nummer merket **Ikke bekreftet** hvis serveren din tillater det: en måte som ennå ikke kan nå deg, utelates og nevnes, og du beholder dine egne trinn i stedet. Ingenting endres før du klikker på **Lagre endringer**.

**Telefon for folk på vakt**, ved siden av, ber alle på vakt om å ha et verifisert nummer for SMS, telefonsamtaler eller WhatsApp, eller et nummer for SMS eller telefonsamtaler merket **Ikke bekreftet** hvis serveren din tillater det. Så lenge du ikke har noe, sier denne siden det over **Legg til telefonen din**, og Beredskap og Oppsettets helse nevner deg. Ingen blir låst ute.

## Legg til en regel

:::steps
### Åpne kortet

Gå til **Brukerinnstillinger → Slik når man meg**, åpne fanen for typen tilkalling, og finn kortet for alvorlighetsgraden.

### Velg metoden

Klikk **Legg til varslingsregel**. Velg en av de verifiserte metodene dine under **Varslingsmetode**; en metode du ikke har verifisert, blir ikke tilbudt, bortsett fra et nummer for SMS eller telefonsamtaler som en administrator har lagt til, hvis serveren din tillater det: under navnet står det **Lagt til av administrator · Aktiv (Ikke bekreftet)**.

### Velg hvordan en push høres ut

For en telefon velger du under **Push-varsling** enten **Kritisk varsel** eller **Normal**. For enhver push-enhet velger du **Gjenta til det bekreftes**. Se [Push-regler](#push-regler).

### Sett ventetiden

Velg **Varsle meg etter**: **Umiddelbart**, **5 minutter**, **10 minutter**, **15 minutter**, **30 minutter** eller **1 time**. Klikk så **Legg til varslingsregel** i dialogen.
:::

Kortet viser reglene sine i rekkefølge etter ventetid, med **Varslingsmetode** og **Varsle etter** for hver.

## Endre eller slett en regel

- **Rediger** i raden til en regel endrer ventetiden. Vil du sende en regel til en annen metode, sletter du den og legger til en ny.
- På en push-regel klikker du merkelappen under metoden for å bytte mellom **Kritisk varsel** og **Normal**, eller for å endre hvor ofte den gjentas. Det lagres med en gang.
- **Slett** spør først, og sier om alvorlighetsgraden blir stående uten regel. En alvorlighetsgrad uten regel faller tilbake på de verifiserte metodene dine; se [Når en alvorlighetsgrad ikke har noen regel](#når-en-alvorlighetsgrad-ikke-har-noen-regel).

## Push-regler

En regel som tilkaller en telefon, bestemmer hvordan pushen høres ut:

| Valg | Hva telefonen gjør |
| --- | --- |
| **Kritisk varsel** | Ringer selv når telefonen er på lydløs eller i Ikke forstyrr, når Critical On-Call Alerts er slått på i appen OneUptime On-Call. En ny telefonregel starter her. |
| **Normal** | Følger telefonens innstillinger for lyd, lydløs og Ikke forstyrr. |

En push-regel, for en telefon eller en nettleser, kan også sende pushen på nytt til noen bekrefter: **Ikke gjenta**, standarden, eller **Hvert minutt**, **Hvert 2. minutt**, **Hvert 3. minutt**, **Hvert 5. minutt**, **Hvert 10. minutt**, **Hvert 15. minutt** eller **Hvert 30. minutt**. Den gjentas opptil 10 ganger til, og stopper så snart hendelsen, varselet eller episoden er bekreftet. En tilkalling som fortsetter etter en bekreftelse, som en ny varsling, gjentas til noen den har tilkalt, svarer, eller hendelsen, varselet eller episoden er løst: [Når flere policyer tilkaller](/docs/on-call/policies#når-flere-policyer-tilkaller) nevner dem. Se [Kritiske vaktvarsler](/docs/self-hosted/push-notifications#kritiske-vaktvarsler-overstyre-lydløs-modus).

## Når en alvorlighetsgrad ikke har noen regel

En alvorlighetsgrad prosjektet legger til senere, får regler innen noen minutter, laget ut fra valgene du allerede har gjort på den fanen: de samme metodene, etter de samme ventetidene, og en push som lyder og gjentas på samme måte. Hadde du ingen regler på den fanen, får den den verifiserte e-posten din, med en gang. Når prosjektet ditt har en standardrekkefølge, følger e-posten din den i stedet: se [Standardrekkefølgen](#standardrekkefølgen).

En tilkalling som likevel ikke finner noen regel, sendes til de verifiserte metodene dine uansett, og du får en e-post om det; se [Når ingen regel passer](/docs/notifications/index#når-ingen-regel-passer).

:::details Slå av en alvorlighetsgrad med vilje
API-et kan lagre en reservasjonsregel, med `isOptOut` satt og uten metode: da blir du ikke tilkalt i det hele tatt for den typen tilkalling og den alvorlighetsgraden, og ingenting trer inn i stedet. Raden viser **Dempet – varslinger er slått av for denne regelen**, og å slette den slår tilkallingene på igjen. Til du sletter den, får en metode du verifiserer senere, ingen regel der. En alvorlighetsgrad som legges til senere, blir også stum når hver regel du har på den fanen, er en reservasjon.
:::

:::details Slå av reserveløsningen for et helt prosjekt
En Prosjekteier, eller noen med **Manage Billing**, kan sette prosjektets `disableOnCallNotificationFallback` via API-et. En tilkalling som ikke finner noen regel, blir da ikke levert, og loggen dens sier at brukeren må legge til regler under **Brukerinnstillinger → Slik når man meg**.
:::

## Reglene til en kollega

Prosjekteiere og Prosjektadministratorer kan se og endre den samme siden for alle i prosjektet: Under **Brukere** åpner de personen, og deretter **Slik når man meg** i seksjonen **Vakt**. **Beredskap**, rett ved siden av, viser om hver alvorlighetsgrad når personen. Når noen andre legger til, endrer eller sletter reglene dine, får du en e-post om det, og hver endring står i prosjektets revisjonslogg.

De kan også legge til et nummer for SMS eller telefonsamtaler for noen, under **Varslingsmetoder** rett ved siden av. Bare eieren kan verifisere det, men administratoren av en selvdriftet server kan la et oppkall nå det før det: se [Bekreft teammedlemmenes telefonnumre](/docs/self-hosted/twilio-integration#5-bekreft-teammedlemmenes-telefonnumre). Nummeret kan da komme på et trinn uten å vente, merket **Ikke bekreftet** der det velges og i trinnet sitt, og så snart eieren verifiserer det, forsvinner merket, og trinnene som nevner det, blir som de er. Med den innstillingen slått av, slik den alltid er på OneUptime Cloud, når et oppkall et nummer først når det er verifisert, og et trinn som fortsatt nevner et uverifisert nummer, er også merket **Ikke bekreftet**, med grunnen til at det ikke sendes.

## Feilsøking

:::details Telefonen min var stille ved en kritisk tilkalling
Sjekk at regelens push er **Kritisk varsel** og ikke **Normal**, og at **Kritiske varsler** er slått på for telefonen under **Brukerinnstillinger → Varslingsmetoder**, på fanen **Push-varslinger**.
:::

:::details Jeg blir tilkalt to ganger for hver hendelse
Hver verifisert metode har en regel for hver alvorlighetsgrad, sendt med en gang. Slett reglene du ikke vil ha, eller gi dem en ventetid. En hendelse i en episode kan tilkalle deg én gang for hendelsen og én gang for episoden, gjennom to policyer.
:::

:::details Jeg fikk en e-post selv om regelen min sier SMS
Tilkallingen fant ingen regel for sin type eller alvorlighetsgrad, og falt tilbake på de gratis metodene dine: legg til regelen på riktig fane og riktig kort. Eller e-posten var en oppdatering om noe du eier, og den følger **Varslingsinnstillinger**, ikke reglene dine. **Vaktlogger** viser bare tilkallinger.
:::

## Neste steg

:::cards
- [Varslingsmetoder](/docs/notifications/notification-methods): Legg til og verifiser metodene reglene dine peker på.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Hvordan en vaktpolicy tilkaller folk, nivå for nivå.
- [Push-varsler](/docs/self-hosted/push-notifications): Kritiske varsler, alarmlyder og gjentakelser på telefoner.
- [Slik når OneUptime deg](/docs/notifications/index): Hvordan metoder, regler og innstillinger henger sammen.
:::

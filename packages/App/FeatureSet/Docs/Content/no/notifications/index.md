# Slik når OneUptime deg

OneUptime når deg på to måter. Det tilkaller deg når en hendelse eller et varsel utløses mens du har vakt, og det holder deg oppdatert om det du eier: et notat på hendelsen din, en monitor som endret status, den neste vakten din. Begge deler kommer til adressene du har i **Brukerinnstillinger**, prosjekt for prosjekt. Denne siden forklarer hvordan delene henger sammen, hvor de er, og hva du starter med.

:::cards
- [Tre sider, tre spørsmål](#tre-sider-tre-spørsmål): Metoder, vaktregler og varslingsinnstillinger, og hva hver av dem avgjør.
- [Hvor du finner dem](#hvor-du-finner-dem): Sidene i brukerinnstillingene, seksjon for seksjon.
- [Dette starter du med](#dette-starter-du-med): Metodene, reglene og innstillingene et nytt medlem får.
- [Når ingen regel passer](#når-ingen-regel-passer): Hvordan en tilkalling likevel når deg, og hvem som får beskjed.
- [Språket i tilkallingene dine](#språket-i-tilkallingene-dine): Tilkallinger på språket du har valgt, og hva som forblir på engelsk.
:::

## Slik fungerer det

```mermaid title="To måter OneUptime når deg på, gjennom de samme metodene"
flowchart TB
    page["En hendelse eller et<br/>varsel tilkaller deg<br/>på vakt"] --> rules["Slik når man meg"]
    owned["Noe skjer med<br/>noe du eier"] --> settings["Varslingsinnstillingene<br/>dine"]
    rules --> methods["De verifiserte metodene<br/>dine: e-post, telefon,<br/>push, chat"]
    settings --> methods
```

- En vaktpolicy tilkaller deg når en av eskaleringsreglene dens nevner deg, et team du er med i, eller en vaktplan der du har vakt. «Slik når man meg» avgjør da hvilke av metodene dine OneUptime prøver, og etter hvor lang tid.
- Når noe skjer med noe du eier, eller med vaktene dine, avgjør varslingsinnstillingene dine hvilke kanaler oppdateringen går gjennom.
- I begge tilfeller bruker OneUptime bare metoder du har verifisert, i prosjektet tilkallingen eller oppdateringen kommer fra.

## Tre sider, tre spørsmål

| Side | Hva den inneholder | Spørsmålet den svarer på |
| --- | --- | --- |
| **Varslingsmetoder** | E-postadressene, telefonnumrene og WhatsApp-numrene dine, Telegram-, Slack-, Microsoft Teams- og Mattermost-kontoene dine, push-enheter og webhooks | Hvor kan OneUptime nå meg? |
| **Slik når man meg** | For hver type tilkalling og hver alvorlighetsgrad: hvilken metode som prøves, og etter hvor lang tid | Hvordan blir jeg tilkalt mens jeg har vakt? |
| **Varslingsinnstillinger** | For hver hendelse om noe du eier, eller om vaktene dine: hvilke kanaler som brukes | Hva annet får jeg vite om, og hvor? |

De er atskilt med vilje. Å slå på alle kanaler i **Varslingsinnstillinger** tilkaller deg aldri, og en metode du ikke har verifisert blir aldri brukt, uansett hva reglene dine sier.

> [!IMPORTANT]
> Metoder, regler og innstillinger hører til ett prosjekt. Sett dem opp i hvert prosjekt du jobber i: **Brukerinnstillinger** viser alltid prosjektet du er i.

## Hvor du finner dem

Åpne **Brukerinnstillinger**, til høyre i linjen under topplinjen. Sidemenyen samler alt om hvordan OneUptime når deg:

| Seksjon | Sider |
| --- | --- |
| **Kom i gang** | **Veiledet onboarding**: en steg-for-steg-gjennomgang av hvordan OneUptime når deg; **Oppsettsjekkliste**: hva som gjenstår å sette opp, i den rekkefølgen som teller |
| **Varsler og varslinger** | **Varslingsmetoder**, **Slik når man meg**, **Varslingsinnstillinger** og **E-postinnstillinger**, der du bestemmer hvor mange e-poster oppdateringene dine blir til |
| **Tilkallinger og anrop** | **Vaktlogger**: hver gang du ble tilkalt i dette prosjektet, og hva som ble sendt; **Innkommende telefonnumre**: nummeret en policy for innkommende anrop ringer deg på |
| **Profil og kalender** | **Kalenderfeed**: vaktene dine i kalenderappen din, og påminnelser før de starter; **Egendefinerte felt**: opplysninger prosjektet ditt ber medlemmene om |
| **Arbeidsområde** | **Slack**, **Microsoft Teams**, **Mattermost** og **Matrix**: din egen konto, i hvert arbeidsområde prosjektet har koblet til |

**Kom i gang** og **Varsler og varslinger** er åpne; de andre seksjonene starter sammenslått, og en seksjon åpner seg selv når du er på en av sidene dens. **Arbeidsområde** vises bare når prosjektet har koblet til Slack, Microsoft Teams, Mattermost eller Matrix.

Prosjekteiere og Prosjektadministratorer kan også se oppsettet ditt: Under **Brukere** åpner de raden din og seksjonen **Vakt** i den, med **Beredskap**, **Varslingsmetoder** og **Slik når man meg**. De kan legge til en metode for deg der, men koden går til selve metoden, så bare du kan verifisere den. På en selvdriftet server der administratoren tillater det, sendes det ingen kode til et nummer for SMS eller anrop som de legger til, og nummeret kan tilkalle deg før du verifiserer det, merket **Ikke bekreftet** i Slik når man meg: se [Reglene til en kollega](/docs/notifications/on-call-rules#reglene-til-en-kollega).

## Dette starter du med

Når du blir medlem av et prosjekt med en verifisert påloggings-e-post, setter OneUptime deg opp slik at en tilkalling alltid kan nå deg:

1. Påloggings-e-posten din legges til som en verifisert e-postmetode.
2. For hver alvorlighetsgrad, på hver av de fire fanene i **Slik når man meg**, sender en regel deg en e-post så snart du blir tilkalt.
3. En rekke oppdateringer om det du eier, og om vaktene dine, er slått på via e-post. Se [Varslingsinnstillinger](/docs/notifications/notification-settings#hva-som-er-slått-på-for-et-nytt-medlem).

Hver metode du verifiserer senere, får de samme reglene: en regel for hver alvorlighetsgrad, sendt så snart du blir tilkalt. Å verifisere et telefonnummer for SMS betyr altså at hver tilkalling også sender deg en SMS. Vil du bare ha SMS ved kritiske tilkallinger, sletter du SMS-reglene for de andre alvorlighetsgradene. Se [Slik når man meg](/docs/notifications/on-call-rules#reglene-du-starter-med). Når prosjektet ditt har en standardrekkefølge, følger e-posten din og hver metode du verifiserer den i stedet: se [Standardrekkefølgen](/docs/notifications/on-call-rules#standardrekkefølgen).

## Oppsettsjekklisten

**Brukerinnstillinger → Oppsettsjekkliste** åpner **Your setup checklist**: alt OneUptime trenger for å nå deg, i den rekkefølgen som teller. Et steg lenker til siden der det gjøres, og **Kontroller på nytt** leser alt på nytt.

| Seksjon | Hva den sjekker |
| --- | --- |
| **So we can reach you** | Du har en metode, hver metode du har lagt til er verifisert, minst én av dem er på en kanal prosjektet har slått på, og ingen er et nummer eller en e-postadresse der de siste tilkallingene ikke ble levert |
| **How you want to be paged** | Hver alvorlighetsgrad har en regel, på hver av de fire fanene i **Slik når man meg** |
| **Staying informed** | Du får vite når en vakt starter, og bak hver kanal du har slått på i **Varslingsinnstillinger**, står en verifisert metode |
| **Nice to have** | Et nummer for innkommende anrop, Slack- og Microsoft Teams-kontoene dine, en kalenderlenke og profilfeltene dine |

**Staying informed** nevner bare push for en oppdatering som ikke når deg på noen annen måte: hver oppdatering et nytt medlem får via push, kommer også på e-post.

**Nice to have** teller ikke med i fremdriftslinjen, og det gjør heller ikke et steg som bare noen andre kan fikse. Linjen øverst oppsummerer:

| Overskrift | Hva den betyr |
| --- | --- |
| **Alt er klart** | Tilkallinger når deg, og det er ingenting igjen å gjøre |
| **Noen ting må fortsatt settes opp** | En alvorlighetsgrad har ingen regel, eller et steg er ikke gjort ennå |
| **Ingenting kan nå deg ennå** | Ingen av metodene dine kan brukes: ingen er verifisert, eller hver verifisert metode er på en kanal dette prosjektet har slått av, eller er et nummer eller en e-postadresse der de siste tilkallingene ikke ble levert |
| **Du er satt opp og har ikke vakt akkurat nå** | Alt er klart for dagen en policy nevner deg |

Så lenge et steg gjenstår, åpner **Brukerinnstillinger** på denne sjekklisten, og på **Varslingsmetoder** når ingenting vesentlig gjenstår. En lenke til en annen side i **Brukerinnstillinger** åpner fortsatt den siden.

Når du står i en vaktpolicy og oppsettet ditt ikke er ferdig, viser bjellen øverst på hver side **Fullfør oppsettet av varslingene dine**, og hvorfor: de siste tilkallingene dine ble ikke levert, ingenting kan nå deg, en alvorlighetsgrad har ingen regel, eller prosjektet ditt ber om en telefonmetode du ikke har verifisert. Den åpner denne sjekklisten, eller **Slik når man meg** for telefonen. **Skjul i en uke** legger den bort i denne nettleseren, og den forsvinner av seg selv når oppsettet ditt er ferdig.

## Når ingen regel passer

En tilkalling kan nå deg for en type og en alvorlighetsgrad du ikke har noen regel for, for eksempel en alvorlighetsgrad som ble lagt til etter at du ble medlem. Eller hver av reglene dine for den går gjennom en kanal som er slått av, for eksempel SMS i et prosjekt der SMS er slått av, eller angir en metode som ikke lenger kan brukes, for eksempel en telefon som ikke lenger mottar varsler. OneUptime tilkaller deg likevel, via det du har verifisert:

1. Hver gratis metode du har: push-enheter, e-postadresser, Slack, Microsoft Teams og Mattermost. Slack og Microsoft Teams brukes bare mens prosjektets tilkobling til dem fungerer.
2. Har du ingen av dem, én betalt metode, i denne rekkefølgen: SMS, et telefonanrop, WhatsApp, Telegram. Det er den første du har verifisert, på en kanal prosjektet har slått på.
3. Har du heller ingen av dem, en webhook.

Du får en e-post om det, og det gjør også eierne av vaktpolicyen, eller Prosjekteiere hvis policyen ikke har noen. Er ingenting verifisert, kan tilkallingen ikke leveres, og e-posten sier det i stedet. Det sier den også, og hvorfor, når ingen av disse metodene tok imot tilkallingen. Disse e-postene holdes tilbake mens tilkallingene fortsetter å komme, slik at en storm av tilkallinger ikke blir en storm av e-poster. Hvordan du legger til den manglende regelen, står under [Slik når man meg](/docs/notifications/on-call-rules#når-en-alvorlighetsgrad-ikke-har-noen-regel).

## Språket i tilkallingene dine

Tilkallingene dine skrives på språket ditt: det du velger i språkmenyen nederst på hver side, eller under **Språk** på **Brukerprofil**. Til du velger et, er de på engelsk.

| Kanal | Språk |
| --- | --- |
| E-post, SMS, push-varslinger og Telegram | Språket ditt |
| Dine egne meldinger i Slack, Microsoft Teams og Mattermost | Språket ditt |
| Telefonsamtaler | Språket ditt, når Twilio-kontoen som ringer, bruker en av OneUptimes stemmer; ellers engelsk. Se [Hva et anrop sier](/docs/notifications/on-call-rules#hva-et-anrop-sier) |
| WhatsApp | Engelsk |

Det som endres, er OneUptimes egne ord: emnelinjer, overskrifter, knapper og setninger, og navnene hvert nye prosjekt starter med, som Identifisert og Kritisk hendelse. Det teamet ditt har skrevet, står som det ble skrevet: titler, beskrivelser, rotårsaker og navnene på prosjekter, team og statuser prosjektet ditt har gitt navn selv. En SMS på et språk med egen skrift, som russisk, japansk eller persisk, tar flere deler enn en på engelsk.

## Feilsøking

:::details Jeg hadde vakt, men ingenting nådde meg
Åpne **Brukerinnstillinger → Tilkallinger og anrop → Vaktlogger**. Ingen rad for hendelsen betyr at vaktpolicyen dens aldri tilkalte deg: sjekk eskaleringsreglene dens, og hvem som hadde vakt. For en rad med status **Feil** forteller **Vis statusmelding** hvorfor, for eksempel en kanal prosjektet har slått av. Sjekk deretter at metodene dine er verifisert, og at **Your setup checklist** ikke har noe utestående under **So we can reach you**.
:::

:::details Jeg får e-poster om ting jeg aldri har bedt om
Du eier tingen, direkte eller gjennom et team, eller tingen har ingen eiere og du er Prosjekteier. Slå av hendelsen under **Brukerinnstillinger → Varslingsinnstillinger**, eller skru ned mengden under **Brukerinnstillinger → E-postinnstillinger**.
:::

:::details Tilkallingene mine er på engelsk, selv om dashbordet ikke er det
Dashbordet følger nettleseren din til du velger et språk. Velg det i språkmenyen nederst på hver side, eller under **Språk** på **Brukerprofil**. WhatsApp-meldinger forblir på engelsk, og det gjør også telefonsamtaler gjennom en Twilio-konto som beholder standardstemmen sin.
:::

:::details Jeg la til et telefonnummer, men det er ikke i reglene mine
Et nummer kommer med i reglene dine når det er verifisert. Klikk **Verifiser** i raden dets, og skriv inn koden. Har kortet dets ingen legg-til-knapp, har prosjektet slått av den kanalen. Se [Varslingsmetoder](/docs/notifications/notification-methods#slå-på-en-kanal-for-prosjektet).
:::

## Neste steg

:::cards
- [Varslingsmetoder](/docs/notifications/notification-methods): Legg til og verifiser adressene OneUptime kan nå deg på.
- [Slik når man meg](/docs/notifications/on-call-rules): Bestem hvilken metode hver tilkalling prøver, og når.
- [Varslingsinnstillinger](/docs/notifications/notification-settings): Velg oppdateringene du får vite om, og via hvilke kanaler.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Hvordan en vaktpolicy avgjør hvem som tilkalles, nivå for nivå.
:::

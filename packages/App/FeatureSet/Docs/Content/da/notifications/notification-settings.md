# Notifikationsindstillinger

Notifikationsindstillinger afgør, hvilke nyheder der når dig om de ting, du ejer, som en hændelse, en monitor eller en statusside, og om dine egne vagter, og via hvilke kanaler. De tilkalder dig aldrig: at tilkalde er dine vagtreglers opgave. Du sætter dem op under **Brugerindstillinger → Notifikationsindstillinger**, med én kontakt pr. begivenhed og kanal.

:::cards
- [Sådan virker indstillingerne](#sådan-virker-indstillingerne): Én kontakt pr. begivenhed og kanal, sendt til hver bekræftet metode.
- [Skift en indstilling](#skift-en-indstilling): Tre klik, gemt med det samme.
- [Hvad der er slået til for et nyt medlem](#hvad-der-er-slået-til-for-et-nyt-medlem): Standardindstillingerne, fane for fane.
- [Færre e-mails](#færre-e-mails): Saml bølgerne, eller drop rutinemails.
:::

## Sådan virker indstillingerne

```mermaid title="En nyhed om noget, du ejer, og hvor den går hen"
flowchart TB
    event["En nyhed, som en note<br/>på din hændelse"] --> setting["Din indstilling<br/>for den begivenhed"]
    setting -->|"e-mail til"| emails["Hver bekræftet<br/>e-mailadresse"]
    setting -->|"alt fra"| nothing["Intet bliver sendt"]
```

- Hver række er en begivenhed, og hver kolonne en kanal: E-mail, SMS, Opkald, Push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost og Webhook. Slack, Microsoft Teams og Mattermost er kun kolonner, når projektet har forbundet dem. En kanal, du ikke har sat op endnu, er ikke en kolonne: Den står over fanerne under **Kanaler, der ikke er sat op endnu**, som et link til at sætte den op.
- WhatsApp leverer kun beskeder, som Meta har godkendt, og OneUptime har dem til opdateringer om hændelser, advarsler, episoder, monitorer, sonder, AI-agenter, statussider, vedligeholdelseshændelser og de fleste vagter. Andre opdateringer, som en SLO's status, et mistet opkald, en sikkerhedssag eller at blive ejer af en tjeneste, har ingen WhatsApp-kontakt, og deres kort siger, at WhatsApp ikke er tilgængelig. De når dig via dine andre kanaler.
- En kanal, der er slået til, sender til hver bekræftet metode, du har på den i dette projekt, ikke kun til én.
- En kanal, der er slået til uden en bekræftet metode bagved, sender intet. Dens kolonne viser **Konfigurer** under navnet, og dens kontakter kan kun slås fra. **Your setup checklist** siger det også, under **Staying informed**.
- En nyhed går til tingens ejere: de personer, der er angivet som ejere, og medlemmerne af dens ejerteams. Har en ting ingen ejere, går den i stedet til Projektejere. Den, som vagttilkaldet for en ny hændelse, advarsel eller episode allerede har nået, får ikke besked igen om, at den er oprettet. En begivenhed om at være blevet tilføjet som ejer går kun til den person, der blev tilføjet. Hvis OneUptime stopper, mens den sender en nyhed til en tings ejere, får de personer, den endnu ikke var nået til, den, når OneUptime er tilbage, et par minutter forsinket, og ingen får den to gange. Feedet for en hændelse, en advarsel, en episode eller en vedligeholdelseshændelse nævner under **Vis ejere** de ejere, en nyhed nåede, og dem, den ikke nåede, med grunden, for eksempel at nyheden er slået fra i deres indstillinger.
- Sikkerhedssager har ingen ejere. En ny sag går til alle, der kan se projektets sager, ved den prioritet, hver af dem vælger, og en tildelt sag går til de personer, den er tildelt. Se [Sikkerhedssager](/docs/telemetry/security-cases#notifikationer).
- Hver e-mail til ejere slutter med et link, "Manage notification preferences", der fører tilbage hertil.

## Skift en indstilling

:::steps
### Åbn dine indstillinger

Gå til **Brugerindstillinger → Notifikationsindstillinger**. Fanerne er **Hændelser**, **Advarsler**, **Overvågning**, **Statussider**, **Planlagt vedligeholdelse**, **Vagt** og **Sikkerhed**.

### Find begivenheden

Hver fane har et eller flere kort, som **Hændelsesepisoder** på fanen **Hændelser**. Hver række er en begivenhed, med en linje, der siger, hvornår den sendes. Over kortene siger fanen, hvor mange af dens begivenheder du hører om, og via hvilke kanaler.

### Klik på en kanal

Klik på en kanals kontakt for at slå den til, og igen for at slå den fra. Et korts første række, **Alle begivenheder**, slår en kanal til eller fra for hver begivenhed på kortet. Hver ændring gemmes med det samme, og kortet viser **Gemt**.
:::

## Hvad der er slået til for et nyt medlem

Når du bliver medlem af et projekt, er disse begivenheder slået til, via e-mail. Alt andet starter slået fra og sender intet, før du slår en kanal til.

| Fane | Slået til via e-mail | Slået fra, indtil du slår dem til |
| --- | --- | --- |
| **Hændelser** | **Hændelse oprettet**, **Hændelsestilstand ændret**, **Påmindelse om hændelse**, **Hændelsens SLA overskredet**, **Hændelsesepisode oprettet**, **Tilstand for hændelsesepisode ændret**, **Hændelse tilføjet til hændelsesepisode**, og også via push: **Nævnt i en postmortem** | **Hændelsesnote oprettet**, **Tilføjet som hændelsesejer**, **Tildelt en hændelse**, **Note til hændelsesepisode oprettet**, **Tilføjet som ejer af hændelsesepisode** |
| **Advarsler** | **Advarsel oprettet**, **Advarselstilstand ændret**, **Påmindelse om advarsel**, **Advarselsepisode oprettet**, **Tilstand for advarselsepisode ændret**, **Advarsel tilføjet til advarselsepisode** | **Advarselsnote offentliggjort**, **Tilføjet som advarselsejer**, **Note til advarselsepisode offentliggjort**, **Tilføjet som ejer af advarselsepisode** |
| **Overvågning** | **Sondestatus ændret for din monitor**, **Monitor har ingen aktive sonder**, **SLO-status ændret**, **Tilføjet som SLO-ejer**, **Undtagelse tildelt mig**, **Sondestatus ændret**, **Sonde en hovedversion bagud**, **Tilføjet som sondeejer**, **Tilføjet som tabelejer**, **Tilføjet som pipelineejer**, **Tilføjet som ejer af en tjeneste eller infrastruktur**, **Cloudbudget passerer en tærskel**, **Tilføjet som dashboardejer**, **Tilføjet som ejer af arbejdsgang**, **Arbejdsgang fejler**, **Tilføjet som runbookejer**, **Tilføjet som monitorgruppeejer**, **Tilføjet som Runner-ejer**, **Runner-status ændret**, **XCP-ng-API-token udløber snart** | **Monitor oprettet**, **Monitorstatus ændret**, **Tilføjet som monitorejer**, **AI-agentstatus ændret**, **Tilføjet som AI-agentejer**, **Cloudomkostningsrapport** |
| **Statussider** | **Min offentlige note godkendt eller afvist**, og også via push: **Offentlig note venter på min godkendelse** | **Statusside oprettet**, **Statusside-meddelelse offentliggjort**, **Tilføjet som statussideejer** |
| **Planlagt vedligeholdelse** | **Påmindelse om vedligeholdelse** | **Vedligeholdelseshændelse oprettet**, **Vedligeholdelsestilstand ændret**, **Vedligeholdelsesnote oprettet**, **Tilføjet som vedligeholdelsesejer** |
| **Vagt** | **Du går på vagt**, **Du er den næste på vagt**, **Du går af vagt**, **Tilføjet til vagtordningspolitik**, **Fjernet fra vagtordningspolitik**, **Ubesvaret opkald**, **Tilføjet som ejer af vagtpolitik**, **Tilføjet som ejer af vagttidsplan**, **Tilføjet som ejer af indgående opkaldspolitik**, og også via push: **Før min vagt starter**, **Min kommende vagt bliver tildelt en anden** | Ingen |
| **Sikkerhed** | **Tilføjet som datalagerejer**, og også via push: **Ny sikkerhedssag** (sager med prioritet High og Kritisk), **Sikkerhedssag tildelt mig**, **Playbook-trin venter på min godkendelse**, **Responsmål for sikkerhedssag**, **Opgave i sikkerhedssag tildelt mig**, **Trin i sikkerhedssag holder ikke længere**, **OneUptime AI overdrog en sikkerhedssag til personer**, **En hunt fandt sikkerhedsbegivenheder** | Ingen |

> [!IMPORTANT]
> **Monitorstatus ændret** starter slået fra. Vil du vide, når en overvågning, du ejer, går ned eller kommer op igen, så slå den til på fanen **Overvågning**.

**Tilføjet som ejer af en tjeneste eller infrastruktur**, på kortet **Tjenester og infrastruktur**, er én kontakt for hver tjeneste, RUM-applikation, database, kø, vært, klynge, cloud-ressource og anden infrastruktur, du bliver ejer af. Beskeden siger, hvilken det er.

**Tilføjet som monitorgruppeejer**, på kortet **Monitorer**, og **Tilføjet som Runner-ejer**, på kortet **Dashboards og automatisering**, fortæller dig, når nogen tilføjer dig som ejer af en monitorgruppe eller en Runner.

**Runner-status ændret**, på kortet **Dashboards og automatisering**, fortæller dig én gang, når en Runner, du ejer, går offline efter 5 minutter uden et heartbeat, og én gang, når den er tilbage. En Runner, der bliver ved med at falde ud og komme tilbage, fortæller dig det én gang, ikke hver gang. En Runner uden ejere giver Projektejerne besked. Efter at OneUptime selv har været nede, får Runnere 5 minutter til at genoprette forbindelsen, før nogen af dem meldes offline.

**Arbejdsgang fejler**, på kortet **Dashboards og automatisering**, fortæller dig én gang, når en arbejdsgang, du ejer, begynder at fejle, og én gang, når den virker igen. En arbejdsgang, der fejler nu og da, fortæller dig det én gang, ikke hver gang. En arbejdsgang uden ejere giver Projektejerne besked. Se [Få besked, når en arbejdsgang fejler](/docs/workflows/runs-and-logs#få-besked-når-en-arbejdsgang-fejler).

**Sonde en hovedversion bagud**, på kortet **Sonder**, fortæller dig én gang, når en tilpasset sonde, du ejer, kommer en hovedversion eller mere bagud for OneUptime, med det, den mangler, indtil den bliver opdateret. En sonde uden ejere giver Projektejerne besked.

## Dine vagter

Fanen **Vagt** handler om dig og om de vagtting, du ejer:

- **Du går på vagt**, **Du er den næste på vagt** og **Du går af vagt** følger dine tørn i de vagtplaner, du er med i. På et lag med aktive timer følger de tørnen, ikke hvert tidsrum i den: du går på vagt, når dens første tidsrum begynder, og af vagt, når dens sidste slutter. Vil du have besked før hvert tidsrum, så brug **Før min vagt starter**.
- **Tilføjet til vagtordningspolitik** og **Fjernet fra vagtordningspolitik** fortæller dig, når en vagtpolitik begynder eller holder op med at tilkalde dig: når en af dens eskaleringsregler nævner dig eller holder op med at nævne dig, når du bliver medlem af projektet, og når du bliver medlem af eller forlader et team, som en af dens regler nævner. Bliver du medlem eller forlader du et team, får du besked én gang pr. politik, med hver regel i den, der er ændret. Fjernes du fra en regel, eller forlader du et team, får du kun besked, hvis intet andet i den politik tilkalder dig to minutter senere, så hvis du flyttes til en anden regel eller et andet team, hører du kun om det nye. Intet sendes, før du bliver medlem af et projekt, eller når du fjernes fra et.
- **Før min vagt starter** sender påmindelser før dine vagter (som standard 1 dag før), på de tidspunkter, du vælger lige under den eller under **Brugerindstillinger → Profil og kalender → Kalenderfeed**, og **Min kommende vagt bliver tildelt en anden** fortæller dig, når en anden dækker en vagt, du er blevet mindet om. Se [Kalenderfeeds](/docs/on-call/calendar-feeds#påmindelser-og-meddelelser-om-ny-tildeling).
- **Ubesvaret opkald**, på kortet **Indgående opkaldspolitikker**, fortæller ejerne af en politik for indgående opkald, at en, der ringede, ikke nåede nogen. Se [Politik for indgående opkald](/docs/on-call/incoming-call-policy#ubesvarede-opkald).
- **Tilføjet som ejer af vagtpolitik**, **Tilføjet som ejer af vagttidsplan** og **Tilføjet som ejer af indgående opkaldspolitik** fortæller dig, når du bliver ejer af en af dem, via en ejerregel eller af en person på dens side Ejere.

## Sikkerhedssager

Fanen **Sikkerhed** handler om de sikkerhedssager, du kan se:

- **Ny sikkerhedssag** har en prioritet under sit navn: den laveste prioritet, en sag skal have for at give dig besked. Den er **Høj og højere**, medmindre du vælger **Kun Kritisk**, **Mellem og højere**, **Lav og højere** eller **Alle sager**.
- **Sikkerhedssag tildelt mig** følger de sager, der er tildelt dig, og dem, der er tildelt de teams, du er med i.
- **Playbook-trin venter på min godkendelse** beder dig godkende eller afvise et playbook-trin på en sag, hvor du må godkende trin.

Se [Sikkerhedssager](/docs/telemetry/security-cases#notifikationer).

## Godkendelse af offentlige noter

Kortet **Godkendelse af offentlige noter** på fanen **Statussider** handler om offentlige noter, der venter på godkendelse, før de offentliggøres, i et projekt, der kræver det:

- **Offentlig note venter på min godkendelse** fortæller dig, at en offentlig note, eller en redigering af en, venter på et trin, du godkender, ved navn eller gennem et team. Du bliver ikke spurgt om en note, du selv har sendt, eller om et trin efter et, du har godkendt. Du bliver spurgt om hvert trin én gang: når noten når det, eller når du bliver en af dets godkendere, mens noten venter, fordi godkendelsestrinnene blev ændret, eller du kom med i et team, et trin nævner. Den er fra start slået til via e-mail og push, og **Email Rollup** holder den aldrig tilbage: de kunder, noten er skrevet til, venter på den.
- **Min offentlige note godkendt eller afvist** fortæller dig, at en note, du sendte til godkendelse, blev godkendt og offentliggjort, eller afvist, med begrundelsen. Den er fra start slået til via e-mail.

Se [Godkendelse af offentlige noter](/docs/incidents/notes-owners-and-feed#godkendelse-af-offentlige-noter).

## Færre e-mails

Disse kontakter afgør, hvilke nyheder der når dig, ikke hvor mange e-mails de bliver til. **Brugerindstillinger → E-mailindstillinger** har to kort til det, begge kun for dig, i dette projekt:

- **Email Rollup** samler en bølge af nyheder i én e-mail: de første kommer stadig én ad gangen, resten samlet et par minutter senere.
- **Fewer routine emails** slår med **Reduce routine emails** e-mails fra om noter, nye ejere, nye monitorer og statussider, tilføjelser til episoder og ændringer i vagtpolitikker.

Se [Notifikationsoversigt](/docs/emails/notification-rollup).

## Fejlfinding

:::details En kontakt er slået til, men intet kommer frem
Tjek, at du har en bekræftet metode på den kanal under **Brugerindstillinger → Notifikationsmetoder**. For sms, opkald, WhatsApp og Telegram skal projektet også have slået kanalen til.
:::

:::details Der er ingen WhatsApp-kontakt til en opdatering
WhatsApp leverer kun beskeder, som Meta har godkendt, og OneUptime har ingen til den opdatering, så dens kort siger, at WhatsApp ikke er tilgængelig. Vælg en anden kanal til den, som sms eller Push.
:::

:::details Jeg ejer en monitor, men hører aldrig, når den går ned
**Monitorstatus ændret** starter slået fra. Slå en kanal til for den, på fanen **Overvågning**.
:::

:::details Jeg får stadig e-mails, efter at jeg har slået alt fra
Tilkald følger dine vagtregler, ikke disse kontakter, og e-mails om login, sikkerhed og fakturering er ikke nyheder om ting. Hvert projekt har sine egne indstillinger, så tjek det projekt, e-mailen kom fra. Se [Sådan når man mig](/docs/notifications/on-call-rules).
:::

## Næste skridt

:::cards
- [Notifikationsmetoder](/docs/notifications/notification-methods): Tilføj de metoder, dine indstillinger sender til.
- [Sådan når man mig](/docs/notifications/on-call-rules): Bestem, hvordan et tilkald når dig.
- [Notifikationsoversigt](/docs/emails/notification-rollup): Færre, fyldigere e-mails under en bølge.
- [Sådan når OneUptime dig](/docs/notifications/index): Hvordan metoder, regler og indstillinger hænger sammen.
:::

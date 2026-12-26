# Prosjektinnstillinger

Prosjektinnstillinger inneholder det som gjelder for hele prosjektet: navnet, verktøyene det er koblet til, nøklene, hvordan folk logger inn, faktureringen og revisjonssporet. Det meste setter du opp én gang og kommer sjelden tilbake til. Denne siden er et kart over det og dekker innstillingene som ikke har en egen side: prosjektets detaljer, etiketter og sletting av prosjektet.

:::cards
- [Finn en innstilling](#finn-en-innstilling): Hva hver seksjon i sidemenyen inneholder.
- [Prosjektets detaljer](#prosjektets-detaljer): Navnet, ID-en og tilgang for støtte.
- [Unike navn](#unike-navn): Om to poster av samme slag kan dele et navn.
- [Produkter](#produkter): Produktene dette prosjektet viser, og dem det skjuler.
- [Etiketter](#etiketter): Merker for ressurser, tillatelser og regler.
- [Slett prosjektet](#slett-prosjektet): Hva det krever, og hva som forsvinner med det.
:::

## Åpne prosjektinnstillinger

Gå til **Produkter → Innstillinger → Prosjektinnstillinger**. Sidemenyen grupperer sidene i seksjoner, og bare **Grunnleggende** er åpen fra start: klikk på tittelen til en seksjon for å åpne den. En seksjon åpnes av seg selv på enhver side i den.

```mermaid title="Hva prosjektinnstillinger inneholder"
flowchart LR
    settings["Prosjektinnstillinger"] --> project["Prosjektet: detaljer,<br/>etiketter, importer"]
    settings --> connect["Det det kobles til:<br/>chat, telemetri, KI"]
    settings --> access["Hvem som kommer inn:<br/>nøkler, domener,<br/>innlogging"]
    settings --> records["Penger og spor:<br/>fakturering, revisjon"]
```

## Før du begynner

- **En rolle som kan endre prosjektet.** Prosjekteiere og Prosjektadministratorer endrer de fleste av disse innstillingene. Fakturering, varslingskanaler og sletting av prosjektet krever mer, som hver seksjon sier.
- **I OneUptime Cloud: abonnementet som inkluderer en innstilling.** Noen innstillinger krever et abonnement: se [Innstillinger som krever et abonnement](/docs/configuration/billing#innstillinger-som-krever-et-abonnement).

## Finn en innstilling

| Seksjon | Sider | Hvor du leser mer |
| --- | --- | --- |
| **Grunnleggende** | **Prosjekt**, **Produkter**, **Etiketter**, **Koble til datakilder**, **Onboarding av medlemmer** | [Prosjektets detaljer](#prosjektets-detaljer), [Unike navn](#unike-navn), [Produkter](#produkter), [Etiketter](#etiketter) |
| **Arbeidsområde** | **Slack**, **Microsoft Teams**, **Mattermost**, **Matrix**, **Varsling Regler**, **Videosamtaler** | [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams), [Mattermost](/docs/workspace-connections/mattermost), [Matrix](/docs/workspace-connections/matrix), [Videosamtaler](/docs/workspace-connections/video-calls) |
| **Telemetri og APM** | **Inntaksnøkler**, **Dataoppbevaring**, **Personvern og vasking**, **Forbruk** | [Inntaksnøkler](/docs/telemetry/ingestion-keys), [Dataoppbevaring](/docs/telemetry/data-retention), [Drop-filtre og scrub-regler](/docs/telemetry/drop-filters-and-scrub-rules), [Telemetriforbruk](/docs/telemetry/usage) |
| **Varslinger** | **Varslingskanaler**, **Varslingslogger**, **Mobilapper** | [Varslinger](#varslinger) |
| **KI** | **AI-funksjoner**, **LLM-leverandører**, **AI-kreditter**, **MCP-server**, **Eksterne MCP-servere**, **AI-resultater**, **KI-aktivitet** | [LLM-leverandører](/docs/ai/llm-provider), [Eksterne MCP-servere](/docs/ai/external-mcp-servers), [MCP-server](/docs/ai/mcp-server), [AI SRE](/docs/ai/ai-sre#kostnadskontroll) |
| **Avansert** | **Domener**, **API-nøkler**, **Importer fra et annet verktøy** | [Egne domener](/docs/status-pages/branding-and-domains#egendefinerte-domener), [API-nøkler](/docs/permissions/index#api-nøkler), [Bytt fra Opsgenie](/docs/moving-to-oneuptime/opsgenie) og de andre flytteveiledningene |
| **Fakturering og fakturaer** | **Fakturering**, **Fakturaer** | [Fakturering og bruk](/docs/configuration/billing) |
| **Sikkerhet** | **SSO**, **SCIM**, **Revisjonslogger** | [SSO](/docs/identity/sso), [SCIM](/docs/identity/scim), [Revisjonslogger](/docs/configuration/audit-logs), [Eksport av revisjonslogg](/docs/configuration/audit-log-export) |
| **Faresone** | **Slett prosjekt** | [Slett prosjektet](#slett-prosjektet) |

**Fakturering og fakturaer** og **AI-kreditter** finnes bare i OneUptime Cloud: en selvhostet installasjon har ingen fakturering.

## Prosjektets detaljer

**Prosjektinnstillinger → Grunnleggende → Prosjekt** har prosjektets kort: **Prosjektdetaljer**, **Unike navn** og, i OneUptime Cloud, **Tilgang for kundestøtte**.

**Prosjektdetaljer** viser prosjektets navn og ID:

- **Prosjektnavn**: klikk på **Rediger Prosjekt** for å gi prosjektet nytt navn. Et navn har minst 2 tegn. Å gi nytt navn krever en Prosjekteier eller tillatelse til å redigere prosjektet eller administrere fakturering.
- **Prosjekt-ID**: kopier den til API-et, CLI-en og Terraform, eller når du skriver til støtte.
- **Data Residency**: i OneUptime Cloud, hvor prosjektets data skal ligge, når OneUptime har registrert det. Bare OneUptime angir det.

**Tilgang for kundestøtte** avgjør i OneUptime Cloud om OneUptimes støtteteam kan åpne prosjektet. Slå på **Gi OneUptime-støtte tilgang til dette prosjektet** når du vil ha hjelp: OneUptime spør først, fordi støtte da kan se og endre alt i prosjektet, og du klikker på **Gi støtte tilgang**. Slå det av når de er ferdige: det lagres med en gang. Prosjekteiere og Prosjektadministratorer endrer det.

## Unike navn

**Unike navn**, under **Prosjektinnstillinger → Grunnleggende → Prosjekt**, avgjør om to poster av samme slag kan dele et navn i prosjektet. Så lenge **Krev unike navn** er slått på, avviser OneUptime et navn som en annen post av samme slag allerede har, enten det skrives her, sendes via API-et eller angis i Terraform, og uansett store og små bokstaver og mellomrom: `API Health Check` og `api health check` er ett navn. Bryteren lagrer når du slår den om. Prosjekteiere og Prosjektadministratorer endrer det.

Den er slått på i et nytt prosjekt. Et prosjekt som fantes fra før, beholder den slått av, fordi prosjektets API-klienter og Terraform-konfigurasjoner kan regne med navn som gjentar seg: slå den på når du er klar.

Under bryteren viser kortet hvert navn prosjektet allerede har mer enn én gang, slag for slag, med en lenke til hver post og dagen den ble laget. Et OpenStack-budsjett åpnes på skyens **Forbruk**-side, og et sammendrag for et arbeidsområde på fanen **Sammendrag** på Slack-, Microsoft Teams-, Mattermost- eller Matrix-siden det hører til. AI-agenter har ingen side i dashbordet, så kortet nevner dem uten lenke og sier det. Å slå bryteren på avviser ingenting som finnes: de postene fortsetter å virke til noen gir dem nytt navn, og bare en ny post eller en navneendring trenger et eget navn. Å lagre en post med sitt eget navn igjen, uansett store og små bokstaver, er ingen navneendring.

Listen til hvert slag merker også de postene, med **Samme navn som en annen post av typen monitor** (eller mal, nøkkel og så videre) og dagen hver ble laget, og sier over listen hvor mange det er. En liste merker bare postene du kan åpne.

Uansett hva bryteren sier, varsler et skjema mens du skriver et navn som en annen post av samme slag allerede har, og lenker til den posten. Så lenge bryteren er slått på, sier varselet også at lagringen ville blitt avvist.

Bryteren gjelder slagene du gir navn og velger etter navn: monitorer, monitorgrupper, sonder, SLO-er, malene for hendelser, varsler, vedlikehold og statussider, API-nøkler, inntaksnøkler, egendefinerte roller, LLM-leverandører, pipelines, budsjetter og tilkoblinger. Hendelser og registreringer av det som skjedde gjentar navnene sine med vilje og er utelatt: hendelser, varsler, episoder, vedlikeholdshendelser og kunngjøringer på statussider, og det samme gjelder det OneUptime oppdager, som verter og pods. Team, etiketter, vaktpolicyer, vaktplaner, statussider, arbeidsflyter og noen andre slag har et eget navn i hvert prosjekt, uansett hva bryteren sier.

Når OneUptime gir en post navn for deg, som en monitor laget fra en anbefaling eller en importert, og navnet er tatt, legger det til et tall i stedet for å avvise det: `API Health Check 2`.

## Produkter

**Prosjektinnstillinger → Grunnleggende → Produkter** velger produktene dette prosjektet viser i menyen **Produkter**, på Hjem og i Søks liste. Hvert produkt har en bryter som lagrer når du slår den om: på viser produktet. Brukere, Team og Prosjektinnstillinger vises alltid, og **Vis alle produkter** viser alle igjen.

Et skjult produkt er ikke slått av. Det flyttes til **Flere produkter**, den siste raden i menyen **Produkter**: Søk finner det fortsatt, sidene og API-et virker fortsatt, og dataene fortsetter å komme. Den som har festet det, beholder festet.

På en selv-hostet server kan en hovedadministrator også slå av et produkt for alle prosjekter, under **Innstillinger → Produkter** i Admin Dashboard (se [Kjør bare det du trenger](/docs/installation/docker-compose#kjør-bare-det-du-trenger)). Et slikt produkt har ingen bryter her: Det viser **Slått av på denne serveren**, sammen med hvem som kan slå det på.

Hvert produkt vises til noen skjuler det her. Ingen produkter skjules av seg selv: det en Prosjekteier eller Prosjektadministrator sa på Hjem at prosjektet skal brukes til, setter bare opp de første stegene der, og et produkt som ikke er satt opp ennå, blir værende på sin plass i menyen.

Hvert produkt sier hva det er for dette prosjektet: **I bruk**, **Ikke satt opp** eller, i OneUptime Cloud, abonnementet det trenger. Når et skjult produkt begynner å motta data, sier Hjem fra til Prosjekteiere og Prosjektadministratorer og tilbyr **Vis det** eller **Hold skjult**.

Prosjekteiere, Prosjektadministratorer og alle som kan redigere prosjektet, endrer den; alle andre i prosjektet kan se den.

Under **Monitorer** legger bryteren **Monitorgrupper** monitorgrupper til i Monitorer-menyen. Den er av i et nytt prosjekt, lagres når du slår den om, og å slå den av sletter ingen gruppe. Å endre den krever rollen Prosjekteier, eller en egendefinert rolle med tillatelsen Edit Project eller Manage Billing. Se [Monitorgrupper](/docs/monitor/monitor-groups).

## Etiketter

Etiketter er merker du setter på monitorer, hendelser, statussider og andre ressurser. De filtrerer og grupperer lister, og de begrenser hvor langt et teams tillatelser og prosjektets regler rekker.

:::steps
### Åpne etiketter

Gå til **Prosjektinnstillinger → Grunnleggende → Etiketter**.

### Opprett en etikett

Klikk på **Opprett Etikett**. Gi den et **Navn** og, om du vil, en **Beskrivelse**. **Etikettfarge** er allerede valgt, en farge ingen etikett på siden bruker ennå: velg en annen om du foretrekker det. Klikk på **Opprett Etikett** for å lagre den.
:::

I OneUptime Cloud krever det Growth-abonnementet å opprette og endre etiketter. Se [Etiketter](/docs/permissions/index#etiketter) for hvordan etiketter begrenser tillatelser, og [Etikett- og eierregler](/docs/configuration/label-and-owner-rules) for å sette etiketter på ressurser når de opprettes.

I en liste vises etikettene til en post under hverandre; er det flere enn fire, vises de tre første med en lenke til resten. Overalt der etiketter står oppført (i lister, på siden til en post og i hver etikettvelger), står de i naturlig rekkefølge: etiketter der navnet begynner med et tall, kommer først, i rekkefølgen til tallet (`2. Team` før `10. Owner`), deretter de andre alfabetisk, uansett store og små bokstaver. Vil du bestemme rekkefølgen på etikettene dine, begynner du navnene med et tall, som `1. Category` og `2. Subcategory`.

### Arkivere en etikett

For å fase ut en etikett arkiverer du den fra radens meny **⋯** i stedet for å slette den. Alt som har etiketten, beholder den, og du kan fortsatt filtrere på den, men ingen kan legge den til på noe igjen: Hver etikettvelger utelater den, og API-et, Terraform og MCP avviser den. Dialogen viser reglene og tillatelsene som er satt opp til å bruke etiketten, og som fortsetter å bruke den til du endrer dem. Arkiverte etiketter vises for seg, i den sammenslåtte delen **Arkiverte etiketter**, der **Fjern fra arkivet** setter en tilbake. **Slett** viser først alt etiketten ville blitt fjernet fra, og tilbyr **Arkiver i stedet**.

**Brukes av**, i menyen på raden til en etikett, teller postene av hver type som har etiketten, og åpner dem én side om gangen. Poster du ikke kan åpne, telles, men navngis ikke.

En etikett som har samme navn som en annen etikett fra før navn måtte være forskjellige, merkes med **Samme navn som en annen etikett**, og listen viser hvor mange det er: sammenlign med **Brukes av** hvor hver av dem brukes, og gi så den ene nytt navn med **Gi nytt navn** på raden til etiketten.

## Varslinger

**Prosjektinnstillinger → Varslinger** inneholder hvordan prosjektet sender varslinger:

- **Varslingskanaler**: kortet **Varslingskanaler** slår SMS, telefonsamtaler, WhatsApp og Telegram på eller av for prosjektet. Alle fire er av fra start. En Prosjekteier, en **Faktureringsadministrator** eller noen med **Manage Billing** slår dem på. Siden har også, sammenfoldet under **Flere innstillinger**, hvordan medlemmer tilkalles som standard, i **Standardrekkefølge for nye medlemmer** og **Telefon for folk på vakt** (se [Standardrekkefølgen](/docs/notifications/on-call-rules#standardrekkefølgen)), om vaktanrop skiller taleposten fra en person, i **Talepost ved vaktanrop** (se [Talepost ved vaktanrop](/docs/self-hosted/twilio-integration#talepost-ved-vaktanrop)), hva vaktanrop sier i stedet for tittelen, i **Melding for anrop** (se [Hva et anrop sier](/docs/notifications/on-call-rules#hva-et-anrop-sier)), prosjektets egne e-postservere i **Egendefinerte SMTP-konfigurasjoner** (se [SMTP](/docs/emails/smtp)) og dets egen Twilio-konto (se [Twilio-integrasjon](/docs/self-hosted/twilio-integration)). I OneUptime Cloud har den saldoen som disse meldingene betales fra: se [Forhåndsbetalte saldoer](/docs/configuration/billing#forhåndsbetalte-saldoer).
- **Varslingslogger**: hver varsling prosjektet har sendt, med én fane per kanal: **E-post**, **SMS**, **WhatsApp**, **Telegram**, **Webhook**, **Anrop**, **Push** og **Arbeidsområde**. Fanen **Webhook** beholder bare skjemaet og verten i hver adresse: resten er webhookens hemmelighet. Hva hver status betyr: [Varslingslogger](/docs/notifications/notification-logs).
- **Mobilapper**: hvor du får appene for iOS og Android. Se [Apper – Oversikt](/docs/mobile-desktop-apps/index).

## Slett prosjektet

Å slette et prosjekt sletter alt i det, for alle medlemmer: monitorer, hendelser, statussider og vaktoppsett med en gang, telemetrien innen et døgn. Ingenting bringer det tilbake.

:::steps
### Åpne faresonen

Gå til **Prosjektinnstillinger → Faresone → Slett prosjekt**.

### Klikk på Slett Prosjekt

Klikk på **Slett Prosjekt**. En dialog ber deg bekrefte.

### Skriv prosjektets navn

Skriv navnet nøyaktig slik det er. **Slett Prosjekt** forblir låst til du gjør det. I OneUptime Cloud spør dialogen også hvorfor du forlater oss: svaret er valgfritt.

### Bekreft

Klikk på **Slett Prosjekt**. OneUptime sletter prosjektet og tar deg ut av det.
:::

> [!CAUTION]
> Sletting av prosjektet kan ikke angres. Det krever en Prosjekteier eller tillatelse til å slette prosjektet.

I OneUptime Cloud sier du opp et prosjekts abonnement ved å slette prosjektet: faktureringen stopper når prosjektet er slettet. Et prosjekt som faktureres via en skymarkedsplass, får en siste belastning for forbruket sitt, og kjøpet på markedsplassen forblir aktivt til du sier det opp der.

## Feilsøking

:::details En seksjon i sidemenyen ser ut til å mangle
Alle seksjoner unntatt **Grunnleggende** er slått sammen fra start. Klikk på tittelen til seksjonen for å åpne den. På en selvhostet installasjon finnes verken seksjonen **Fakturering og fakturaer** eller siden **AI-kreditter**.
:::

:::details Rediger Prosjekt er låst
Å gi nytt navn krever en Prosjekteier eller tillatelse til å redigere prosjektet eller administrere fakturering. Den låste knappen nevner tillatelsen du mangler.
:::

:::details Slett Prosjekt forblir låst i dialogen
Skriv prosjektets navn nøyaktig slik dialogen viser det: store og små bokstaver teller.
:::

:::details Et navn avvises fordi prosjektet krever unike navn
En annen post av samme slag har navnet, uansett store og små bokstaver og mellomrom. Velg et annet navn, eller gi den andre posten nytt navn først: **Unike navn**, under **Prosjektinnstillinger → Grunnleggende → Prosjekt**, viser navnene prosjektet har mer enn én gang, med en lenke til hver post. Hvis bare en arkivert post har navnet, fjern den fra arkivet eller velg et annet navn.
:::

## Neste steg

:::cards
- [Inviter personer](/docs/permissions/inviting-people): Få teamet ditt inn i prosjektet.
- [Fakturering og bruk](/docs/configuration/billing): Abonnementet ditt, betalingsmetoder, fakturaer og bruk.
- [Revisjonslogger](/docs/configuration/audit-logs): Se hvem som endret hva i prosjektet.
- [SSO](/docs/identity/sso): La folk logge inn med identitetsleverandøren din.
:::

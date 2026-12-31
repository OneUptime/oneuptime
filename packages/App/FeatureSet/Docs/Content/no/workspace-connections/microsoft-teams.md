# Microsoft Teams

Koble OneUptime til Microsoft Teams for å publisere hendelser, varsler, episoder, planlagt vedlikehold, monitorer og vaktoppdateringer i kanalene og chattene dine, gi hver hendelse sin egen kanal og la responders handle fra Teams: bekrefte, løse, legge til notater, tilkalle vakten, opprette hendelser og spørre OneUptime AI.

:::cards
- [Koble til Microsoft Teams](#koble-til-microsoft-teams): Administratorsamtykke, påloggingen din og appen i hvert team.
- [Be alle om å koble til kontoen sin](#be-alle-om-å-koble-til-kontoen-sin): Send på én gang en melding til hvert medlem som ikke har koblet til kontoen sin.
- [Varslingsregler](#varslingsregler): Bestem hvilke hendelser som publiseres hvor, og hvilke som får sin egen kanal.
- [Snakke med OneUptime-boten](#snakke-med-oneuptime-boten): Kommandoer, spørsmål og skjemaer i en chat med boten.
- [Vakt-tagger](#vakt-tagger): Hold taggen til et team lik dem som har vakt, og tilkall den.
- [Handle på hendelser, varsler og begivenheter fra Microsoft Teams](#handle-på-hendelser-varsler-og-begivenheter-fra-microsoft-teams): Knappene på kortene fra OneUptime.
:::

## Slik fungerer det

```mermaid title="Fra en begivenhet i OneUptime til et kort i Microsoft Teams"
flowchart TB
    event["En hendelse, et varsel eller en begivenhet<br/>opprettes eller endres"] --> rules{"Varslingsregler<br/>der betingelsene passer"}
    rules -->|"En kanal<br/>for hver"| own["En egen kanal<br/>i teamet du velger"]
    rules -->|"Publiser i en eksisterende<br/>kanal eller chat"| existing["Kanalene og chattene dine"]
    own --> card["Et kort med knapper"]
    existing --> card
    card -->|"En responder trykker på én"| change["Endringen gjøres i OneUptime,<br/>som den responderen"]
```

Tre ting får dette til å fungere:

- **Prosjektets tilkobling**, gjort én gang: en Microsoft 365-administrator gir samtykke til OneUptime-appen for organisasjonen din.
- **OneUptime-appen i hvert team** du vil ha varslinger i. Microsoft lar bare boten publisere i et team den er lagt til i.
- **Hver persons egen tilkobling**: personens Microsoft Teams-konto koblet til personens OneUptime-konto. Knapper, kommandoer og reaksjoner handler som den personen, med personens tillatelser i prosjektet.

Én Microsoft 365-organisasjon kan være koblet til mer enn ett prosjekt, for eksempel produksjon og staging. Knappen på et kort handler i prosjektet kortet ble sendt for, for eksempel prosjektet til hendelsen kortet gjelder. En melding til boten handler i prosjektet til kanalen den sendes i, for eksempel en hendelses kanal, ellers i det ene prosjektet avsenderens Microsoft Teams-konto er koblet til i. Når ingenting viser hvilket, spør boten avsenderen hvilket prosjekt personen mener, med en knapp for hvert prosjekt personen er med i, og fortsetter der når personen har valgt. I en samtale med OneUptime AI gjelder valget for oppfølgingsspørsmålene, til det går en time uten et, og svarene sier hvilket prosjekt de kommer fra. Innen den timen stiller **Ask in another project** avsenderens siste spørsmål på nytt i et annet av personens prosjekter: med en gang når personen har ett annet, ellers etter å ha spurt hvilket. I en personlig chat tilbyr boten det som en knapp ved skrivefeltet.

## Før du begynner

- **En rolle som kan koble til prosjektet:** **Prosjekteier**, **Prosjektadministrator** eller **Prosjektmedlem**. Å avinstallere krever **Prosjekteier** eller **Prosjektadministrator**.
- **En Microsoft 365-administrator** som gir administratorsamtykke, én gang for hele organisasjonen.
- **Growth-planen på OneUptime Cloud** for varslingsregler og sammendrag. Se [Varslingsregler under Growth-planen](#varslingsregler-under-growth-planen).
- **På en selvdriftet server,** først en Teams-bot som er satt opp for den. Se [Microsoft Teams-integrasjon](/docs/self-hosted/microsoft-teams-integration).

## Koble til Microsoft Teams

:::steps
### Gi administratorsamtykke

Gå til **Prosjektinnstillinger** > **Arbeidsområde** > **Microsoft Teams**, og klikk på **Gi administratorsamtykke**. En Microsoft 365-administrator logger på og tillater OneUptime-appen for organisasjonen. Kortet sier deretter **Admin Consent Completed** og nevner organisasjonen, for eksempel Contoso (contoso.onmicrosoft.com). Til et workspace er koblet til, inneholder seksjonen **Arbeidsområde** i menyene Hendelser, Varsler, Planlagt vedlikehold, Monitorer og Vakt **Koble til et arbeidsområde**, som også fører hit.

### Koble til kontoen din

Klikk på **Connect with Microsoft Teams**, og logg på med jobbkontoen din. OneUptime leser teamene i organisasjonen din; **Vis team** viser dem.

### Legg til OneUptime-appen i hvert team (påkrevd)

Å koble til kontoen din er ikke nok i seg selv. Microsoft lar bare OneUptime-boten publisere i et team den er lagt til i, så gjør dette for hvert team du vil ha varslinger i:

- I Microsoft Teams klikker du på "..." ved siden av **teamnavnet** (ikke kanalnavnet).
- Velg **Manage team** > **Apps** > **More apps**, finn **OneUptime**, og klikk på **Add**.

På OneUptime Cloud åpner **Åpne Teams Store** appen i Microsoft Teams Store, der **Add to a team** gjør det samme. På en selvdriftet server installerer du i stedet pakken fra **Last ned app-manifest-zip**: bare den inneholder serverens bot. Hvis en testvarsling sier at OneUptime-appen ikke er installert i teamet, er det dette trinnet som ble hoppet over.

### Koble til alle andre

Hver person kobler til sin egen Microsoft Teams-konto under **Brukerinnstillinger** > **Arbeidsområde** > **Microsoft Teams** med **Connect my account with Microsoft Teams**, for å handle på hendelser og få direktemeldinger som seg selv. Den seksjonen vises så snart prosjektet er koblet til Microsoft Teams. For å få med et helt team på én gang, se [Be alle om å koble til kontoen sin](#be-alle-om-å-koble-til-kontoen-sin).

### Legg til en varslingsregel

Gå til **Hendelser** > **Arbeidsområde** > **Microsoft Teams**. Seksjonen **Arbeidsområde** viser bare chat-workspacene prosjektet ditt har koblet til, så **Microsoft Teams** vises der så snart det er koblet til. Opprett en regel, for eksempel en som publiserer i en Teams-kanal når en hendelse opprettes, og klikk deretter på **Test regel** i raden.
:::

> [!NOTE]
> Å installere OneUptime for deg selv, eller legge den til i en chat, er en annen installasjon og lar den ikke publisere i et teams kanaler. **Private kanaler** krever at appen er lagt til i selve kanalen: åpne kanalen > "..." > **Manage channel** > **Apps** > **Add an app**. **Delte kanaler** kan ikke motta varslinger: Microsoft Teams støtter ikke boter i delte kanaler.

## Be alle om å koble til kontoen sin

Ingen kan koble til Microsoft Teams-kontoen til noen andre, heller ikke en administrator: hver person logger på med sin egen. For å få med et helt team ber en **Prosjekteier** eller **Prosjektadministrator** alle på én gang under **Prosjektinnstillinger** > **Arbeidsområde** > **Microsoft Teams**. Kortet **Members' Microsoft Teams accounts** viser hvor mange medlemmer som har koblet til kontoen sin. **Ask everyone to connect** får OneUptime-boten til å sende hvert medlem som ikke har gjort det, en melding med en knapp **Connect Microsoft Teams account** som kobler til kontoen med ett klikk.

- **Hvem som får en melding.** Hvert medlem av prosjektet som ikke har koblet til Microsoft Teams-kontoen sin, er i et team OneUptime-appen er lagt til i, og som OneUptime finner der ut fra e-postadressen eller brukerhovednavnet (UPN) til vedkommende. Den som er blitt bedt om det de siste 24 timene, blir ikke bedt igjen, så ber du igjen dagen etter, får bare de som fortsatt ikke har koblet til kontoen sin, en påminnelse.
- **Hva kortet sier.** Hvor langt utsendingen har kommet mens meldingene går ut, og deretter hvem som ba om det, og hvor mange medlemmer som fikk en melding. Medlemmer OneUptime ikke fant, nevnes ved navn på kortet: legg appen til i teamet deres, eller la dem koble til kontoen sin selv under **Brukerinnstillinger** > **Arbeidsområde** > **Microsoft Teams**.
- **Hva knappen kobler til.** Microsoft Teams-kontoen til den som trykker på knappen og logger på, til vedkommendes egen OneUptime-konto. En melding som sendes videre til noen andre, kobler ingenting til medlemmet den ble sendt til.

## Varslingsregler

En varslingsregel sier hvilke hendelser som publiseres i Microsoft Teams, og hvor. Hvert produkt har sine egne regler, under **Arbeidsområde** > **Microsoft Teams** i sin meny:

| Produkt | Faner på produktets **Microsoft Teams**-side |
| --- | --- |
| **Hendelser** | **Hendelser**, **Hendelsesepisoder**, **Sammendrag** |
| **Varsler** | **Varsler**, **Varselsepisoder**, **Sammendrag** |
| **Planlagt vedlikehold** | Én liste med regler |
| **Monitorer** | Én liste med regler |
| **Vakt** | Én liste med regler |
| **SLOs** | Én liste med regler |

Å opprette en regel går gjennom opptil fem trinn:

| Trinn | Hva du angir |
| --- | --- |
| **Grunnleggende** | **Regelnavn** og **Regelbeskrivelse**. |
| **Betingelser** | Hvilke hendelser regelen gjelder for, for eksempel etter alvorlighetsgrad, tilstand, etikett, monitor eller ord i tittelen. De kontrolleres når en hendelse opprettes, og på nytt ved hver oppdatering OneUptime publiserer om den, så en regel for bekreftede hendelser virker når en hendelse bekreftes. En ny regel gjelder for hver hendelse, for eksempel **Alle hendelser**. For å snevre den inn velger du **Bare hendelser som oppfyller betingelsene** og legger til betingelsene. Med to eller flere sier **Samsvarsbetingelse** om alle må passe, eller om én er nok. |
| **Mål** | Hvor den publiserer: en eksisterende kanal i et team du velger, chattene du velger, en kanal for hver hendelse (eller varsel, episode, planlagt vedlikehold, monitor eller vaktpolicy) som opprettes i et team du velger, eller flere av disse sammen. Under steget sier **Hva denne regelen gjør** det i setninger, som regelens kort. |
| **Oppdateringer** | Bare hendelser, varsler, episoder, vedlikeholdshendelser, vaktpolicyer og sikkerhetssaker: hvilke oppdateringer regelen publiserer etter postens første melding. **Alle oppdateringer** publiserer alle, og en ny regel starter med den, unntatt en vaktpolicys. **Bare viktige oppdateringer** publiserer de som betyr mest, som steget lister for hver type post: for en hendelse løsningen eller gjenåpningen av den, endringer i alvorlighetsgrad, offentlige notater og etteranalysen; for en vaktpolicy hvem som har vakt nå, og når ingen har det, som en ny regel for en vaktpolicy starter med; for en sikkerhetssak nye saker og økte prioriteter, ventende godkjenninger, responsmål og saker OneUptime AI overleverer til personer. Med **Velg oppdateringer** krysser du av for dem én etter én, blant dem en hendelses eller et varsels endringer i egendefinerte felt og påminnelsene om at en post fortsatt er åpen. Uansett hva du velger, publiserer regelen postens første melding, og en videosamtale når en starter. En sikkerhetssak har ingen første melding: regelen dens publiserer bare meldingene den velger. Se [Vaktmeldinger](#vaktmeldinger). |
| **Video Call** | Bare hendelser og varsler: start en samtale for hver. Se [Videosamtaler](/docs/workspace-connections/video-calls). |

Hver betingelse leses som en setning: feltet, hvordan det sammenlignes, og verdien. Verdier å velge kommer fra prosjektets egne lister, som tilstander, alvorlighetsgrader, etiketter og monitorer. En regel for vaktpolicyer velger policyene sine under **Vaktpolicy**, som fortsetter å samsvare med en policy etter at den har fått nytt navn, mens **Navn på vaktpolicy** ser etter ord i navnet til en policy. Hver type hendelse som har eiere, har en eierbetingelse, som **Eier av hendelse**: velg personer og team, så samsvarer den med personene og teamene som er registrert som eiere av hendelsen. Å være med i et team som eier hendelsen, teller ikke. En regel samsvarer med en ny hendelse, et nytt varsel, en ny episode, vedlikeholdshendelse, monitor eller vaktpolicy ut fra eierne og etikettene den opprettes med, uansett hvem som legger dem til — skjemaet, eier- og etikettreglene, personen som opprettet den, monitoren eller grupperingsregelen som åpnet den — slik at opprettelsesmeldingen når kanalene en slik regel nevner, og det som blir sagt om den i mellomtiden, kommer etter den meldingen. En eier som legges til senere, får regelen til å samsvare fra den oppdateringen, og en regel som oppretter kanaler, oppretter kanalen da. En arkivert verdi, som en alvorlighetsgrad eller en vaktpolicy, tilbys ikke for en ny betingelse. En regel som allerede har en, beholder den, merket **Arkivert**, og samsvarer fortsatt med hendelsene som har den. En verdi prosjektet ikke lenger har, for eksempel en slettet alvorlighetsgrad eller policy eller en person som har sluttet, blir stående i betingelsen: regelens kort og steget **Betingelser** viser **Ikke lenger i dette prosjektet**, og du kan fjerne den der. Under en betingelse **Navn på vaktpolicy** viser steget hvilke policyer ordene samsvarer med nå, og **Bruk «Vaktpolicy» i stedet** gjør den om til en betingelse **Vaktpolicy** med disse policyene, som fortsetter å samsvare med dem etter at de har fått nytt navn.

En regel for SLO-er publiserer endringene i feilbudsjettpolicyen til et SLO: når SLO-et går inn i et nivå, kommer seg til et mindre alvorlig nivå eller forlater alle nivåer, og når distribusjonene fryses eller tillates igjen. Den publiserer bare i eksisterende kanaler og chatter, siden et SLO ikke får noen egen kanal. Se [Publiser i Slack, Microsoft Teams, Mattermost og Matrix](/docs/slo/error-budget-policy#publiser-i-slack-microsoft-teams-mattermost-og-matrix).

En kanal som regelen oppretter, får navn etter posten sin: hendelse INC-42 får `inc-42`, varsel ALT-7 får `alt-7`, og i et prosjekt uten nummerprefikser får hendelse 42 `incident-42`. Tekst i **Prefiks for kanalnavn** settes foran, så `prod-` gir `prod-inc-42`, og skjemaet viser navnet mens du skriver. For en vedlikeholdshendelse tar prefikset plassen til nummerprefikset: SM-5 får `sm-5`, og `maint-` gir `maint-5`. OneUptime beholder bokstaver, tall, mellomrom, `-` og `_`, opptil de 50 tegnene Microsoft Teams tar imot. Har teamet allerede en kanal med det navnet, for eksempel et annet prosjekts eller en som ble slettet de siste 30 dagene, legger OneUptime til `-2`, `-3` og så videre.

En regel oppretter kanalen sin første gang en hendelse samsvarer med den: når hendelsen opprettes, eller senere, når en oppdatering får den til å samsvare mens den fortsatt er åpen. En regel for bekreftede hendelser oppretter kanalen når hendelsen bekreftes. Microsoft Teams viser kanalene i et team til alle i teamet, så OneUptime legger ikke til noen i en kanal én etter én: alle i teamet du velger kan åpne den, slik regelskjemaet sier under **Hvem som blir med i kanalen**. En privat hendelse, et privat varsel eller en privat episode får en privat kanal, som bare medlemmene ser; legg til folk i Microsoft Teams.

For å få med dem som har vakt, velger du vaktplanene deres under **Nevn dem som har vakt**. Når kanalen opprettes, publiserer OneUptime en melding i den rett etter postens første melding. Meldingen @nevner dem som har vakt i disse vaktplanene, slik at Microsoft Teams varsler dem. Ingen tilkalles. OneUptime finner hver person i teamet ut fra Microsoft Teams-kontoen vedkommende har koblet til OneUptime, eller ellers ut fra vedkommendes e-postadresse. Den som ikke er i teamet, kan ikke åpne kanalene i det, så i stedet står vedkommendes navn i meldingen sammen med årsaken. En privat kanal kan bare åpnes av medlemmene, så legg til de vakthavende i kanalen i Microsoft Teams.

Hver senere oppdatering av posten — en tilstandsendring, et notat, en ny eier — publiseres i kanalene dens, og i de eksisterende kanalene og chattene reglene dens nevner så lenge betingelsene deres stemmer, når en regel som publiserer der, velger den i steget **Oppdateringer**. Unntaket er varsler og hendelser som episoden deres flytter, og varsler som hendelsen de er koblet til, flytter: tilstandsendringen publiseres bare i deres egen kanal, hvis de har en, og episoden eller hendelsen sier i én melding hvor mange som ble flyttet. En kanal reglene dine publiserer i, og som hører om dem, men ikke om episoden eller hendelsen, får vite om dem én gang, i én melding som nevner dem. OneUptime kan ikke arkivere en Microsoft Teams-kanal, så kanalen til en regel blir værende når posten er over; arkiver eller slett den i Microsoft Teams.

En hendelse, et varsel, en episode eller en vedlikeholdshendelse med sin egen kanal har **Åpne i Microsoft Teams** øverst på siden sin i OneUptime, ved siden av tilstandsknappene. Den åpner kanalen i en ny fane, i Microsoft Teams-appen eller i nettleseren. En post med to egne kanaler viser begge under knappen. En post med kanaler i både Slack og Microsoft Teams har i stedet én knapp, **Åpne kanal**, som viser alle. De eksisterende kanalene og chattene reglene dine publiserer i, tilbys ikke.

Siden til posten har også kortet **Microsoft Teams-kanal**, som sier hvem som kan åpne kanalen: alle i teamet, eller for en privat kanal medlemmene, som eierne legger til i Microsoft Teams. OneUptime endrer ikke hvem som er i en Microsoft Teams-kanal. For en Slack-kanal viser kortet hvem som er i den, og legger til personer: se [Hvem som er i kanalen til en post](/docs/workspace-connections/slack#hvem-som-er-i-kanalen-til-en-post).

Kanaler og chatter holder seg lesbare: hver begivenhet publiseres én gang, og postens første tilstand står i kortet som kunngjør posten, ikke i et eget kort. En kjøring av en vaktpolicy er ett kort som redigeres etter hvert som kjøringen eskalerer: hvem som ble tilkalt, hvor ofte og hvordan, hvem som ikke ble det og hvorfor, og hvem som bekreftet. Et nytt kort publiseres bare når noen må handle: en eskaleringsregel nådde ingen, eller kjøringen endte uten at noen bekreftet. At postens eiere eller statussidens abonnenter fikk beskjed, står i feeden dens i OneUptime.

Kortet som kunngjør en hendelse, et varsel, en episode eller en vedlikeholdshendelse, sier også, over knappene sine, hvem som er på den: hvem som eier den og, for en hendelse, hvem som har hvilken hendelsesrolle, varslene som er knyttet til den, og hendelsesregelen for varsler som erklærte den. Kortet redigeres når en av dem endres. Det posten starter med, står der og ikke igjen i egne kort: en hendelse som er erklært fra et varsel, med en eierregel og en Incident Commander, er ett kort i kanalen eller chatten sin, ikke ett hver for varselet, eierne og rollen. En rolle, en eier eller et varsel som kommer senere, publiseres som en oppdatering. Postens feed i OneUptime har en oppføring for hver.

Kortet som kunngjør en post, har med hele beskrivelsen av den. For å holde lange beskrivelser unna en kanal eller chat velger du **De første linjene** eller **Ingen beskrivelse** under **Beskrivelse i meldinger** i regelen: se [Beskrivelser i meldinger](/docs/workspace-connections/slack#beskrivelser-i-meldinger).

**Prosjektinnstillinger** > **Arbeidsområde** > **Microsoft Teams** viser kanalene OneUptime ser i teamene dine, og chattene den er lagt til i, med **Send test** ved siden av hver. En chat vises så snart OneUptime-appen er lagt til i den i Microsoft Teams; **Refresh Chats** henter nye chatter og de nåværende navnene deres.

En varslingsregel kan tilhøre team. **Ansvarlige team** under **Flere felt** forbeholder den teamene du velger: bare medlemmene deres og Prosjektadministratorer kan redigere eller slette den, og alle andre som ser reglene, ser den skrivebeskyttet. Se [Regler som tilhører team](/docs/permissions/index#regler-som-tilhører-team).

### Vaktmeldinger

Ved hvert vaktskifte får kanalene og chattene til en vaktpolicy vite hvem som har vakt, i én linje:

> 📞 @Ana Lee is now on call for Payments until Sat, Nov 14, 2026 at 5:50 PM, then @Bob Diaz.

Payments lenker til policyen i OneUptime. En person nevnes med Microsoft Teams-navnet sitt når vedkommende har koblet Microsoft Teams-kontoen sin til OneUptime, og med navnet sitt i OneUptime frem til da, i hver vaktmelding. Noen som er invitert, men ennå ikke har blitt medlem av prosjektet, nevnes med navnet som ble skrevet inn med invitasjonen, aldri med e-postadressen sin. En person uten navn i OneUptime nevnes med delen av e-postadressen sin før @. Tidspunkter vises i hver lesers egen tidssone. Steget **Oppdateringer** i en regel velger hvilke vaktmeldinger den publiserer, som i Slack, og en ny regel starter med hvem som har vakt nå og når ingen har det: se [Vaktmeldinger](/docs/workspace-connections/slack#vaktmeldinger). Med **Nevn personen som får vakt** slått på nevner meldingen personen, så Microsoft Teams varsler vedkommende, når vedkommende har koblet Microsoft Teams-kontoen sin.

## Teste en regel

**Test regel** i en regels rad publiserer en testmelding for den regelen i kanalene den nevner, så du ser at den kommer frem. **Testvarsling sendt** sier hvor du skal se når testen gikk ut, og **Testen mislyktes** sier hvorfor når den ikke gjorde det. Hvis regelen oppretter en kanal for hver hendelse, oppretter testen også en ekte, i regelens team, navngitt med regelens prefiks og fem tilfeldige bokstaver, for eksempel `prod-abcde`, som alle i teamet kan se: dialogen sier det før testen kjører. Kanalen blir værende etter testen; slett den i Microsoft Teams når du er ferdig.

I likhet med **Send test** ved siden av en kanal i **Prosjektinnstillinger** > **Arbeidsområde** > **Microsoft Teams** krever den tillatelse til å opprette varslingsregler: **Prosjekteier**, **Prosjektadministrator**, **Prosjektmedlem**, **Innstillingsadministrator**, **Innstillingsmedlem**, eller **Create Workspace Notification Rule** og **Read Workspace Notification Rule** i en egendefinert rolle. For en som bare kan se reglene, som en **Leser**, er **Test regel** låst, og verktøytipset sier hva som kreves; API-et avviser testen med "You do not have permission to send test notifications in this project." På OneUptime Cloud krever det **Growth**-planen å teste en regel, på samme måte som å legge til en.

På OneUptime Cloud krever **Send test** ved siden av en kanal eller en chat også **Growth**-planen, siden det å publisere i en kanal er det regler og sammendrag gjør. **Send test nå** på et sammendrag krever tillatelse til å opprette sammendrag (**Create Workspace Notification Summary** og **Read Workspace Notification Summary** i en egendefinert rolle) og, på OneUptime Cloud, **Growth**-planen; for alle andre er den låst, og verktøytipset sier hva som kreves. En MCP-klient som er koblet til med skrivebeskyttet tilgang, kan ikke sende noen test.

## Sammendrag

Fanen **Sammendrag** i **Hendelser** > **Arbeidsområde** > **Microsoft Teams** (og i **Varsler**) publiserer et gjentakende sammendrag i kanalene du nevner: hvor mange hendelser eller varsler det var, hvor raskt de ble bekreftet og løst, og en liste med lenker. En privat hendelse, et privat varsel eller en privat episode telles med som alle andre, men listen viser bare nummeret med lenken, som i `INC-7 (private incident)`: ikke alle i kanalen har lov til å åpne den. Et nytt sammendrag sendes hver uke og dekker de siste 7 dagene. La **Send første rapport kl.** stå tomt, så sendes det første kl. 09:00 i starten av neste uke, dag eller måned; skjemaet sier når.

Et sammendrag sendes etter klokken i sin **Tidssone**, som starter med din. Det holder klokkeslettet sitt der hele året: et som er satt til 09:00 i Berlin, sendes fortsatt kl. 09:00 i Berlin etter overgangen til sommertid, og datoene i meldingen er også Berlins. Via API-et sender du `timezone` som et IANA-tidssonenavn, som `Europe/Berlin`. Et sammendrag som opprettes uten tidssone, tar tidssonen fra profilen til den som opprettet det, eller UTC når en API-nøkkel oppretter det.

Skjemaet for et sammendrag har fire trinn: **Grunnleggende informasjon** (navnet, kanalene og deres **Team**), **Tidsplan**, **Innhold** (**Hva som skal inkluderes**) og **Filtre** (hvilke hendelser eller varsler det teller).

**Team** viser teamene i Microsoft Teams-tilkoblingen din, og vises når det er mer enn ett; med ett team publiserer sammendraget i det. Et sammendrag lagret med et skrevet teamnavn beholder det, vist slik det ble skrevet, til du velger et team. Når teamene ikke kan vises, ber skjemaet om **Teamnavn** som tekst, sammenlignet med teamets navn uansett store og små bokstaver; et navn to team deler, avvises.

**Send test nå** på raden til et sammendrag publiserer det med en gang. **Sammendrag sendt** sier at alle kanalene fikk det; **Testen mislyktes** sier hvor mange kanaler som ikke gjorde det, og viser hver under årsaken, for eksempel en kanal som ikke ble funnet. Kanalene som fikk testen, beholder den. Hver kanals resultat, av en test eller en planlagt sending, er en rad på fanen **Arbeidsområde** under **Prosjektinnstillinger** > **Varslinger** > **Varslingslogger**: **Suksess**, eller **Feil** med hvorfor under **Årsak**. **Sist sendt** flytter seg bare når minst én kanal fikk sammendraget.

## Varslingsregler under Growth-planen

På OneUptime Cloud hører varslingsregler og sammendrag til **Growth**-planen og høyere. Et prosjekt under den beholder reglene og sammendragene det allerede har, og de fortsetter å publisere i Microsoft Teams. Derfor viser hvert produkts **Microsoft Teams**-side (Hendelser, Varsler, Planlagt vedlikehold, Vakt, Monitorer) planmerknaden med dem under (**Varslingsregler som fortsatt er satt opp**, **Sammendrag som fortsatt er satt opp**): slett en regel, eller slå av eller slett et sammendrag. Å legge til eller endre regler og sammendrag krever **Growth**.

## Bli tilkalt i Microsoft Teams

For å bli tilkalt med direktemelding når du har vakt, legger du til Microsoft Teams som en av varslingsmetodene dine:

:::steps
1. Koble til din egen Microsoft Teams-konto (se [Koble til Microsoft Teams](#koble-til-microsoft-teams)).
2. Gå til **Brukerinnstillinger** > **Varslingsmetoder**, åpne fanen **Arbeidsområdeapper**, og klikk på **Legg til Microsoft Teams-konto**.
3. Klikk på **Send testmelding** i raden. Meldingen kommer i chattene dine i Microsoft Teams.
:::

Å legge den til setter den straks inn i vaktreglene dine, så tilkallinger når deg i Microsoft Teams fra da av. Endre hvilke tilkallinger den får, under **Brukerinnstillinger** > **Slik når man meg**.

## Lagre meldinger som notater

Reager på en melding, eller et svar, i kanalen OneUptime opprettet for en hendelse, et varsel, en episode eller en vedlikeholdshendelse, så lagrer OneUptime den som et notat på den posten. Den fanger opp reaksjonen innen ett minutt og bekrefter med et svar i tråden:

| Reaksjon | Lagret som |
| --- | --- |
| 📌 eller 📍 | Et privat notat, som bare de som kan se posten, kan lese |
| 📣 eller 📢 | Et offentlig notat, vist på statussiden. Bare hendelser og vedlikeholdshendelser. På en privat hendelse et privat notat, og bekreftelsen sier hvorfor. Når prosjektets offentlige notater krever godkjenning, vises det først når det er godkjent, og bekreftelsen sier hvem det venter på: se [Godkjenning av offentlige notater](/docs/incidents/notes-owners-and-feed#godkjenning-av-offentlige-notater). |

Notatet beholder meldingen slik Microsoft Teams viste den: formateringen, lenkene og koden, personene den nevner, ved navn, og filene og bildene som lenker til dem. Et offentlig notat utelater filene og bildene, siden de bare åpnes for teamet ditt.

Det er ordene til den som skrev meldingen: OneUptime-navnet deres når Microsoft Teams-kontoen deres er koblet til, ellers navnet Teams viser. Et privat notat plasseres på tidslinjen der meldingen ble lagt ut, uansett hvor lenge etterpå det lagres. Et offentlig notat plasseres når det lagres, altså når statussiden viser det. Tidslinjen sier hvem som lagret det. Notatet legges ikke ut igjen i kanalen, der meldingen allerede står.

Notatet lagres som deg, med dine tillatelser, og OneUptime-appen må være i teamet. Hvis Microsoft Teams-kontoen din ikke er koblet til ennå, ber OneUptime deg koble den til, i et svar som nevner deg, med en knapp som lagrer meldingen så snart du har gjort det.

## Snakke med OneUptime-boten

Send boten en melding i en personlig chat, eller nevn OneUptime med @ i en kanal eller en gruppechat: der svarer den bare når den nevnes.

| Melding | Hva boten gjør |
| --- | --- |
| `help` | Viser hva den kan gjøre. |
| `incident [title or number]` | Åpner hendelsesskjemaet med tittelen fylt ut. Nummeret til en hendelse, som `42` eller `INC-42`, viser i stedet den hendelsen: se [Håndter en hendelse fra Microsoft Teams](#håndter-en-hendelse-fra-microsoft-teams). |
| `maintenance [title]` | Åpner skjemaet for planlagt vedlikehold med tittelen fylt ut. |
| `oncall` | Viser hvem som har vakt akkurat nå i hver vaktplan du kan se, til når, og hvem som er neste. |
| `page [who] [message]` | Tilkaller personene du nevner med @, om meldingen din, eller sender et kort der du velger hvem som skal tilkalles. Se [Tilkall noen fra Microsoft Teams](#tilkall-noen-fra-microsoft-teams). |
| `ask [question]`, eller et hvilket som helst spørsmål på vanlig språk | OneUptime AI svarer om logger, traces, målinger, hendelser og monitorer, for eksempel "hvilke monitorer er nede akkurat nå?". Svar leser bare: ber du om en endring, sier den hvordan du gjør den her, for eksempel med `incident` eller knappene på OneUptimes kort, eller lenker til Spør AI for alt annet. I en hendelses eller et varsels egen kanal svarer den om den hendelsen eller det varselet. Den kan også lese med prosjektets [eksterne MCP-servere](/docs/ai/external-mcp-servers#i-slack-og-microsoft-teams), bare med verktøyene deres som leser. |
| `show active incidents`, `show active alerts` | Viser det som er åpent nå. |
| `show scheduled maintenance`, `show ongoing maintenance` | Viser kommende, eller pågående, vedlikeholdshendelser. |

Bortsett fra `show`-listene er dette ordene som følger etter `/oneuptime` i Slack; `create incident` og `create maintenance` virker fortsatt også. Å spørre OneUptime AI krever at din egen Microsoft Teams-konto er koblet til, og at AI er slått på for prosjektet. Hvis kontoen din ikke er koblet til, ber boten deg én gang i hver tråd eller chat om å koble den til, med en knapp **Connect Microsoft Teams account**. Se [Spør AI](/docs/ai/ask-ai).

## Startsiden din i Microsoft Teams

Skriv `home` til OneUptime-boten, så svarer den med startsiden din: et kort med det som skjer i prosjektet, slik du har lov til å se det.

- **Vakten din.** Vaktplanene du har vakt i nå, og til når, eller ellers neste vakt.
- **Det som er åpent.** De nyeste åpne hendelsene og varslene du har lov til å lese, hver med en lenke til siden sin i OneUptime.
- **Knappene.** **Declare incident** og **Page someone** svarer som `incident` og `page`, **Who's on call** som `oncall`, og **Refresh** leser kortet på nytt, på samme sted.

Når du legger til OneUptime-appen for deg selv, sender boten deg startsiden din med en gang. Startsiden og `show`-listene leser som deg, så de trenger din egen tilkoblede Microsoft Teams-konto: til den er koblet til, svarer boten med knappen **Connect Microsoft Teams account**. **Åpne OneUptime i Microsoft Teams** under **Brukerinnstillinger** > **Arbeidsområde** > **Microsoft Teams** åpner appen i Teams.

I en Microsoft 365-organisasjon som er koblet til mer enn ett prosjekt, viser startsiden ett prosjekt om gangen. Er Microsoft Teams-kontoen din koblet til i to eller flere av dem, viser `home` og velkomsten ett uten å spørre hvilket: prosjektet du sist byttet til, så lenge du fortsatt er medlem der, ellers det av prosjektene dine som ble koblet til Microsoft Teams først. Under navnet velger du et annet av dine i listen **Switch project** og trykker **Switch**, eller, når du har ett annet, trykker du knappen som nevner det: kortet tegnes på nytt for det prosjektet, og startsiden din åpner deretter på det.

Når appen legges til i et team, sier boten hei der: hvordan man stiller den et spørsmål, og hvor man legger til en varslingsregel som publiserer i kanalene til teamet.

## Opprett hendelser og vedlikehold fra Microsoft Teams

Å skrive `incident` eller `maintenance` til OneUptime-boten åpner et skjema for personen som skrev det, i en personlig chat, en kanal eller en gruppechat. Det fylles ut som den personen: som OneUptime-kontoen personens Microsoft Teams-konto er koblet til (se [Koble til Microsoft Teams](#koble-til-microsoft-teams)), med den kontoens tillatelser i prosjektet. Den som ikke har kontoen koblet til, eller som har en OneUptime-konto som ikke lenger er medlem av prosjektet, får beskjed om hva som må gjøres i et svar som nevner personen, i stedet for skjemaet.

- **Hvem som kan bruke dem.** De som kan opprette en hendelse eller en vedlikeholdshendelse i OneUptime: **Prosjekteier**, **Prosjektadministrator**, **Prosjektmedlem**, **Hendelsesadministrator** og **Hendelsesmedlem** for en hendelse (**Create Incident** i en egendefinert rolle), og **Vedlikeholdsadministrator** og **Vedlikeholdsmedlem** for en begivenhet (**Create Scheduled Maintenance**). Alle andre får beskjed om det, og får ikke noe skjema.
- **Hva et skjema tilbyr.** Hver liste — alvorlighetsgrader, monitorer, monitorstatuser, vaktpolicyer og etiketter — inneholder det personen som ba om det, kan lese, slik som den samme listen i OneUptime, og kortets "not shown"-merknader teller bare disse: med en rolle som er begrenset til noen etiketter, monitorene og vaktpolicyene som har de etikettene. En liste personen ikke kan lese i det hele tatt, utelates. Arkiverte vaktpolicyer tilbys aldri.
- **Hva hendelsen handler om.** På hendelseskortet søker **Affected Resources** i prosjektets verter, nettverksenheter, klynger, databaser, skyressurser og tjenester mens noen skriver, blant dem den personen kan lese, og knytter de valgte til hendelsen: OneUptime AI undersøker og retter det en hendelse er knyttet til (se [Hvilke hendelser en klynges rettelser virker på](/docs/ai/ai-sre#hvilke-hendelser-en-klynges-rettelser-virker-på)). Kortet utelater feltet når personen som ba om det ikke kan lese noen av dem, eller når prosjektet ikke har noen. Monitorer knyttes bare når noen velger dem i kortets liste over monitorer, slik den listen også sier: en monitor som er knyttet til en hendelse en person oppretter, setter kontrollene sine på pause til hendelsen er løst, med mindre den er satt til å fortsette overvåkingen under hendelser (se [Overvåking mens en hendelse er åpen](/docs/incidents/declaring-incidents#overvåking-mens-en-hendelse-er-åpen)). Botens bekreftelse nevner hendelsen ved nummeret, lenker til den og nevner hva den er knyttet til. En valgt ressurs som ikke lenger kan knyttes (slettet, arkivert eller ikke lenger en personen som sender inn kortet kan se), utelates, og boten forteller det til den personen i et svar som nevner personen.
- **I et varsels egen kanal.** Skrevet i kanalen OneUptime opprettet for et varsel, mens varselet er åpent, åpner `incident` et kort som sier at hendelsen opprettes fra det varselet, og som begynner med varselets tittel og de ressursene det er knyttet til som personen som ba om kortet kan se. Hendelsen knyttes til varselet, slik en hendelse som opprettes fra varselets side gjør, varselets eiere blir også eiere av den, og hendelsen til et privat varsel er også privat. Når personen som sender inn kortet ikke kan knytte varsler til hendelser, opprettes hendelsen uten tilknytningen, og boten forteller personen hvorfor.
- **Statussideabonnenter.** Hendelseskortet spør **Notify Status Page Subscribers**, rett etter monitorene sine, på eller av, slik prosjektet ditt lar boksen starte i OneUptime (se [Varslinger til abonnenter](/docs/incidents/settings#varslinger-til-abonnenter)), og hendelsen opprettes slik bryteren blir stående. Det spørres ikke for hendelsen til et privat varsel, som ingen statusside viser. Botens bekreftelse sier om statussideabonnentene blir varslet, med statussidene ved navn (en personen som sender inn kortet ikke kan lese, telles, men nevnes aldri), eller hvorfor ikke: bryteren var av, hendelsen er privat eller har ingen monitorer, ingen statusside viser monitorene dens, eller de sidene har ingen abonnenter ennå. Var bryteren av, sier den også hvordan man forteller dem det senere.
- **Hvilken tilstand hendelsen starter i.** En hendelse som opprettes fra kortet, er erklært for hånd, slik en som erklæres i OneUptime er. I et prosjekt som lar hendelser erklært for hånd starte som bekreftet, starter den som bekreftet når ingen vaktpolicy er valgt, så den tilkaller ingen: kortet sier det under vaktpolicyene sine, og botens bekreftelse sier at den ble bekreftet idet den ble erklært. Velg en policy for å få personene dens tilkalt. Se [Hendelser erklært for hånd](/docs/incidents/states-and-severities#hendelser-erklært-for-hånd).
- **Hva et skjema kan nevne.** I en kanal eller en gruppechat kan alle som er der sende inn skjemaet, og det sendes inn som den som gjør det, med vedkommendes egne tillatelser. Hendelsen eller begivenheten opprettes med de tillatelsene og krediteres den personen. En monitor, vaktpolicy, etikett, alvorlighetsgrad eller status personen ikke kan lese, eller en fra et annet prosjekt, avvises som en prosjektet ikke har, og ingenting opprettes: boten svarer "One of the values you picked ... is not available in this project any more. Please pick it again."

**Execute On-Call Policy** på en hendelse, et varsel eller en episode fungerer på samme måte: den krever tillatelse til å kjøre en vaktpolicy (**Prosjekteier**, **Prosjektadministrator**, **Prosjektmedlem**, **Vaktadministrator** og **Vaktmedlem**, eller **Execute On-Call Policies** i en egendefinert rolle) og til å lese den hendelsen, det varselet eller den episoden, og den tilbyr de aktive vaktpolicyene personen kan lese, så det kan velges én eller flere. Hver valgte policy tilkaller personene sine til en av dem svarer eller hendelsen, varselet eller episoden er løst, også når noen allerede har bekreftet den, og kortet sier det under listen sin. Hvis en ikke kan starte, starter de andre likevel, og svaret nevner den og hvorfor. Å se en monitor eller en vaktpolicy fra et kort leser den også som personen som trykket på knappen.

## Tilkall noen fra Microsoft Teams

I en kanal eller en gruppechat tilkaller `@OneUptime page @Nawaz Dhandala The checkout API is throwing 500s` Nawaz med en gang. Han får en telefonsamtale, en SMS, en pushvarsling eller en e-post, slik hans «Slik når man meg» sier, og hver av dem forteller ham hvem som tilkalte ham, gjennom hvilket team eller hvilken vaktplan, og meldingen din. Hvor du sender kommandoen, avgjør hva tilkallingen gjelder:

- **I en hendelses eller et varsels egen kanal**, den OneUptime opprettet for den, gjelder tilkallingen den hendelsen eller det varselet, og ingenting nytt opprettes. En melding er valgfri der: `@OneUptime page @Nawaz Dhandala` er nok. Personene du tilkaller, tilkalles til en av dem svarer, fra tilkallingen eller ved å bekrefte hendelsen eller varselet; bekrefter noen andre, stopper ikke tilkallingen, men løses den, stopper den.
- **Alle andre steder**, for eksempel i en annen kanal, en gruppechat, en personlig chat med boten eller kanalen til en løst hendelse eller et løst varsel, oppretter OneUptime et varsel med meldingen din som tittel og tilkaller til noen bekrefter varselet. Kortet sier det, og tilkallingen som vises i samtalen, nevner varselet.
- **Hvem som tilkalles med en gang.** Personene du nevner med @, og dem som har vakt i vaktplanene en tagg du nevner med @, følger (se [Vakt-tagger](#vakt-tagger)), når en melding følger etter dem, eller uten melding i en hendelses eller et varsels egen kanal. OneUptime kjenner igjen en person på OneUptime-kontoen vedkommendes Microsoft Teams-konto er koblet til, eller ellers på vedkommendes e-postadresse i Microsoft Teams. Ingen utenfor prosjektet tilkalles.
- **Alt annet gir et kort.** Uten noen nevnt med @, som i en personlig chat med boten, uten melding der tilkallingen trenger en, med en tagg som ikke følger noen vaktplan du kan se, eller med en person OneUptime ikke kjenner igjen, svarer boten med kortet **Page someone**, med det du skrev ferdig utfylt, og sier hvem den ikke kunne velge. I en hendelses eller et varsels egen kanal åpnes kortet med den hendelsen eller det varselet. Velg personer, et team, en vaktplan, som tilkaller den som har vakt i den nå, eller en vaktpolicy, som tilkaller gjennom eskaleringsreglene sine, og send det inn. Alle i samtalen kan sende inn kortet, som seg selv. Når det har tilkalt, fjernes kortet, så ingen tilkaller med det to ganger.
- **Hvor det vises.** Samtalen viser tilkallingen som ett kort som holdes oppdatert: hvem som ble tilkalt og hvordan, hvert team med navnet og personene sine etter, meldingen din, og hvem som bekreftet. Der boten ikke kan poste det, sier svaret dens hvem som ble tilkalt, med en lenke til hendelsen eller varselet.
- **Hvem som kan tilkalle.** I en hendelses eller et varsels egen kanal alle som kan kjøre en vaktpolicy (**Prosjekteier**, **Prosjektadministrator**, **Prosjektmedlem**, **Vaktadministrator** og **Vaktmedlem**, eller **Execute On-Call Policies** i en egendefinert rolle) og lese den hendelsen eller det varselet. Alle andre steder oppretter tilkallingen et varsel, så den krever også tillatelse til å opprette et: **Prosjekteier**, **Prosjektadministrator** og **Prosjektmedlem**, eller **Vaktmedlem** sammen med **Varselmedlem** (**Execute On-Call Policies** og **Create Alert** i en egendefinert rolle). Å tilkalle personer, et team eller en vaktplan direkte, uten en vaktpolicy bak tilkallingen, krever også tilgang til alle vaktpolicyene i prosjektet. Alle andre får beskjed om det i et svar, og ingen tilkalles. På OneUptime Cloud krever tilkalling Growth-planen: under den sier OneUptime hvilken plan som kreves, og ingen tilkalles.

For å holde personer orientert mens andre håndterer det, tilkaller du dem som observatører. I en hendelses eller et varsels egen kanal skriver du `as observers` etter hvem som skal tilkalles, som i `@OneUptime page @Oversight as observers Team Y is on it`, eller velger **Observers: keep them informed** under **Page them as** på kortet. Tilkallingen deres sier at de er observatører, og bekrefter de den, sier det bare at de har sett den: Hendelsen eller varselet blir ikke bekreftet, ingen andres tilkalling stopper, og der tilkallingen vises, står det at de tilkalles som observatører. En tilkalling om noe nytt trenger noen som håndterer det, så alle andre steder avvises `as observers`, og ingen tilkalles.

## Vakt-tagger

Hold en tagg i Microsoft Teams, for eksempel `@Payments on-call`, lik dem som har vakt i én eller flere vaktplaner, slik at alle i teamet kan nevne den med @ for å nå dem. OneUptime endrer medlemmene i taggen ved hver overlevering og hver overstyring, og sjekker den hvert 15. minutt.

:::steps
### Koble en tagg til en vaktplan

Åpne vaktplanen under **Vakt** > **Vaktplaner**. Klikk **Koble til tagg** i kortet **Tagger i Microsoft Teams**, velg teamet, og gi taggen et navn: teamets tagg med det navnet, eller en ny som OneUptime oppretter. Medlemmene byttes straks ut med dem som har vakt.

### Koble den også til den sekundære vaktplanen

For en tagg med både primær og sekundær vakt kobler du den samme taggen til på siden til den sekundære vaktplanen. En tagg kan følge så mange vaktplaner du vil.
:::

- **Hva kortet viser.** Hvem som er i hver tagg nå, teamet, de andre vaktplanene den følger, og om den er **Oppdatert**. En tagg inneholder bare personer fra sitt eget team: en som har vakt, men ikke er i teamet, nevnes med årsaken.
- **Ingen har vakt.** OneUptime tar alle ut av taggen til noen har vakt. En ny tagg trenger noen fra teamet som har vakt, siden Microsoft Teams ikke oppretter tagger uten medlemmer.
- **Tilkall taggen.** `@OneUptime page @Payments on-call The checkout API is down` tilkaller dem som har vakt i vaktplanene taggen følger. Se [Tilkall noen fra Microsoft Teams](#tilkall-noen-fra-microsoft-teams).
- **Hva Microsoft 365 krever.** Å endre tagger krever appens tillatelse `TeamworkTag.ReadWrite.All`, som en Microsoft 365-administrator gir med **Gi administratorsamtykke** under **Prosjektinnstillinger** > **Arbeidsområde** > **Microsoft Teams**. Hvis organisasjonen din ga samtykke før OneUptime kunne holde tagger oppdatert, gir du det igjen én gang.
- **Hvem som kan koble til en.** Rollene som kan redigere vaktplaner: **Prosjekteier**, **Prosjektadministrator**, **Prosjektmedlem**, **Vaktadministrator** og **Vaktmedlem**, eller **Edit On-Call Schedule** i en egendefinert rolle. På OneUptime Cloud krever det abonnementet **Growth** å koble til en.
- **Koble fra.** OneUptime slutter å endre taggen. Taggen og medlemmene blir værende i Microsoft Teams som de er.

## Håndter en hendelse fra Microsoft Teams

Kortet til en hendelse har fire knapper, **Acknowledge Incident**, **Resolve Incident**, **Add Note** og **View Incident**, og resten i menyen, knappen med tre prikker:

| Menypunkt | Hva det gjør |
| --- | --- |
| **Change Severity** | Setter alvorlighetsgraden til hendelsen. |
| **Change Incident State** | Flytter hendelsen til en senere tilstand. |
| **Assign Role** | Gir noen en rolle i hendelsen, som **Incident Commander**. En rolle for én person går over til vedkommende. |
| **Page Someone** | Tilkaller personer, et team, den som har vakt i en vaktplan nå, eller en vaktpolicy om hendelsen, med en valgfri melding. Alle den tilkaller, også personene i en policy, tilkalles til en av dem svarer eller hendelsen er løst. |
| **Edit Custom Fields** | Setter de egendefinerte feltene til hendelsen, hvert fylt ut med det hendelsen har. Et felt som står tomt, tømmes. |

`incident 42`, skrevet til boten, svarer med hendelse 42, disse knappene og menyen. Skriv nummeret slik OneUptime viser det: `42`, `#42` eller `INC-42`. I den egne kanalen til en hendelse viser `incident` alene den hendelsen.

- **Hvem som kan bruke dem.** De som kan gjøre den samme endringen i OneUptime, som i Slack: se [Håndter en hendelse fra Slack](/docs/workspace-connections/slack#håndter-en-hendelse-fra-slack). Hvert punkt svarer med et kort, fylt ut slik personen som trykket på det kan se hendelsen. Alle i samtalen kan sende inn kortet, som seg selv, med sine egne tillatelser.
- **Hva som skjer.** Endringen gjøres som personen som sendte inn kortet, som i OneUptime, og feeden til hendelsen sier hva som endret seg. Boten sier det i et svar som nevner personen, og fjerner kortet, så ingen sender det inn to ganger. **Page Someone** sier hvem som ble tilkalt, eller hvorfor ingen ble det; en hendelse som allerede er løst, tilkaller ingen.
- **Der Microsoft Teams er annerledes.** Et kort kan ikke si under et felt hva som er galt: en verdi som ikke passer, nevnes i et svar, og kortet blir stående for å rettes og sendes inn på nytt. Et felt med dato og klokkeslett er en dag og et klokkeslett, i din egen tidssone. En eldre Teams-klient viser menyen som flere knapper. `incident 42` svarer i samtalen, der alle i den kan se hendelsen.
- **Kort fra før menyen.** De beholder knappen **Execute On-Call Policy**, og den virker fortsatt: **Page Someone** tilkaller også en vaktpolicy. Varsler og episoder beholder sine.

## Handle på hendelser, varsler og begivenheter fra Microsoft Teams

Knappene på OneUptimes kort handler som personen som trykker på dem, i en personlig chat, en kanal eller en gruppechat: som OneUptime-kontoen personens Microsoft Teams-konto er koblet til, med den kontoens tillatelser i prosjektet. **Acknowledge**, **Resolve**, **Change State**, **Add Note** og **Execute On-Call Policy** på en hendelse, et varsel eller en episode, og **Mark as Ongoing**, **Mark as Complete**, **Change State** og **Add Note** på en vedlikeholdshendelse, gjør hver den endringen som samme handling gjør i OneUptime, og den krediteres den personen der: postens tilstandstidslinje og feed viser hvem som endret tilstanden, og notatet er personens. Et notat som lagres fra en melding med en reaksjon, publiseres på samme måte.

- **Hvem som kan bruke dem.** De som kan gjøre den samme endringen i OneUptime. Å bekrefte, løse eller endre tilstanden til en hendelse krever tillatelse til å endre tilstanden: **Prosjekteier**, **Prosjektadministrator**, **Prosjektmedlem**, **Hendelsesadministrator** og **Hendelsesmedlem**, eller **Create Incident State Timeline** i en egendefinert rolle. Et varsel, en episode eller en vedlikeholdshendelse krever den samme tillatelsen for sin egen type (**Create Alert State Timeline**, for eksempel), og et notat krever tillatelse til å publisere den typen notat. I likhet med tilstandspanelet i OneUptime ber de ikke om tillatelse til å redigere selve hendelsen eller varselet. Alle andre får beskjed om det, og ingenting endres.
- **Hvilke poster.** De personen kan lese, som i OneUptime: med en rolle som er begrenset til noen etiketter, hendelsene, varslene, episodene og begivenhetene som har dem. En knapp på en hvilken som helst annen post sier hvorfor, og ingenting endres: på en hendelse personens rolle ikke når, "your access in this project does not include this incident. Ask a Project Admin for access to it."; på en privat hendelse personen ikke er eier av, "this incident is private, so only its owners, Project Owners and Project Admins can see it. Ask one of them to add you as an owner."; og på en som er slettet siden, "the incident was not found. It may have been deleted." På OneUptime Cloud avvises en endring som prosjektets plan ikke omfatter, med planen den krever.
- **Hva Change State tilbyr.** Tilstandene personen kan lese som posten kan gå videre til, i prosjektets rekkefølge: ingen før tilstanden den er i, for en episode som for en hendelse, et varsel eller en vedlikeholdshendelse, siden en tilstandsendring aldri flytter en post opp igjen i listen (se [Rekkefølgen er en reell begrensning](/docs/incidents/states-and-severities#rekkefølgen-er-en-reell-begrensning-ikke-en-visningspreferanse)). En tilstand som [bare er for noen etiketter](/docs/incidents/states-and-severities#begrens-en-tilstand-til-noen-hendelser), utelates når posten ikke har noen av dem. Når personen ikke kan lese noen, sier boten "No incident states are available to you in this project. Ask a Project Admin for access to them."; når posten er i den siste tilstanden den kan nå, sier den "There is no later state to move this incident to." Ingen av dem viser et tomt kort.
- **Add Note på en privat hendelse.** En privat hendelse tar ingen offentlige notater, så kortet spør ikke om notattype og legger til et privat notat. Et kort som ble sendt før den ble gjort privat, legger også til et privat notat, og sier det. Se [Private hendelser tar bare private notater](/docs/incidents/notes-owners-and-feed#private-hendelser-tar-bare-private-notater).
- **Hvor personen får svar.** I et svar i den samme samtalen, kortets tråd i en kanal, som nevner personen, så Microsoft Teams varsler dem. En knapp som trykkes for sent, sier hvem som kom først, og når, for eksempel "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **Hvis kontoen til personen ikke er koblet til.** Svaret ber personen koble den til, med en knapp **Connect Microsoft Teams account**. Knappen åpner personens egne Microsoft Teams-innstillinger i OneUptime og kobler til kontoen i ett trinn, etter innlogging i OneUptime om nødvendig. Deretter fullfører OneUptime det personen trykket på, som personen, og svarer i den samme samtalen; for en knapp som åpner et skjema, eller en kommando, ber det personen trykke på den eller skrive den igjen. Knappen virker én gang, i 30 minutter, og bare for Microsoft-kontoen som trykket på den.

## Godkjenn en retting som OneUptime AI foreslår

En retting som OneUptime AI foreslår til godkjenning, sendes til hendelsens eller varselets kanaler som et kort med endringene og tre knapper. **Review and approve** svarer med et kort med alt rettingen kjører og **Approve and run**, som kjører nøyaktig det, som personen som trykker; når rettingen er godkjent, fjernes det kortet, og personen får vite at rettingen blir gjort. **Dismiss** avviser rettingen, og **View in OneUptime** åpner hendelsen eller varselet. De handler som personen som trykker på dem, som hver knapp på OneUptimes kort: en godkjenning krever tillatelse til å godkjenne rettinger i prosjektet og, for en retting på en klynge eller ressurs, til å redigere den. En retting som endret seg etter at kortet dens ble sendt, avvises, og ingenting kjøres. Se [Godkjenn eller avvis en retting fra Slack eller Microsoft Teams](/docs/ai/ai-sre#godkjenn-eller-avvis-en-retting-fra-slack-eller-microsoft-teams).

## Godkjenne et offentlig notat

Når prosjektets offentlige notater må godkjennes og du slår på Microsoft Teams for **Godkjenning av offentlige notater** i varslingsinnstillingene dine, kommer hvert offentlige notat som venter på et trinn du godkjenner, som et kort til den personlige chatten din med OneUptime-boten: hvem som sendte det, hvilket trinn det venter på, notatet og tre knapper. **Approve** godkjenner det for det trinnet; på det siste trinnet heter knappen **Approve and publish**, og notatet publiseres med en gang. **Reject** svarer med et kort som spør **Why are you rejecting it?**: en begrunnelse er påkrevd, og forfatteren av notatet ser den; når notatet er avvist, fjernes kortet. **View in OneUptime** åpner notatet. Knappene handler som deg, etter de samme reglene som i OneUptime: du må være nevnt på trinnet, selv eller gjennom et team, og du kan ikke avgjøre et notat du sendte selv eller godkjenne to trinn av samme notat. Boten svarer i den samme chatten. Et trykk etter at noen andre har avgjort, eller etter at notatet eller trinnene er endret, avgjør ingenting og sier hva som skjedde. Når notatet er avgjort, endres kortet til hver godkjenner om det, også ditt, så det sier hva som skjedde: godkjent for trinnet sitt og hvem det venter på nå, publisert, avvist, endret eller sendt til godkjenning igjen, publisert uten godkjenning, eller slettet. Det beholder **View in OneUptime**, og **Approve** og **Reject** er borte. Hvis Microsoft Teams-kontoen din ikke er koblet til, ber svaret deg koble den til, og OneUptime godkjenner notatet for deg når du har gjort det; trykk på **Reject** igjen. Når godkjenningstrinnene endres mens et notat venter, endres også meldingen din om det hvis notatet ikke lenger venter på trinnet ditt, eller du ikke lenger blir spurt, og de det nå venter på, får en egen melding. Se [Godkjenning av offentlige notater](/docs/incidents/notes-owners-and-feed#godkjenning-av-offentlige-notater).

## Koble fra

- **Koble fra** kobler bare fra din egen Microsoft Teams-konto, og fjerner samtidig Microsoft Teams-varslingsmetoden din.
- **Uninstall OneUptime from Microsoft Teams**, på **Prosjektinnstillinger** > **Arbeidsområde** > **Microsoft Teams**, kobler fra prosjektet. OneUptime slutter å publisere i Microsoft Teams, og menyene **Arbeidsområde** slutter å vise det. Varslingsreglene og sammendragene beholdes til du kobler til igjen.

> [!WARNING]
> Å avinstallere kobler også fra hvert medlems egen Microsoft Teams-konto i prosjektet, og fjerner Microsoft Teams-varslingsmetodene og trinnene i «Slik når man meg» som brukte dem. Et prosjekt er koblet til én Microsoft 365-organisasjon: for å flytte det til en annen velger du i stedet **Connect a Different Organization** i samme meny. Det avinstallerer OneUptime på samme måte og ber deretter en Microsoft 365-administrator i den andre organisasjonen om samtykke.

## Feilsøking

:::details En test sier at OneUptime-appen ikke er installert i teamet
Microsoft avviste publiseringen fordi boten ikke er i det teamet. Legg appen til i teamet (se [Koble til Microsoft Teams](#koble-til-microsoft-teams)) eller, for en privat kanal, i selve kanalen. Å legge den til i ett team gjør ingenting for de andre.
:::

:::details Microsoft Teams-kortet eller en regel sier Fungerer ikke
Prosjektets Microsoft Teams-kort sier **Fungerer ikke**, siden når og hva Microsoft Teams sa, når det avviser hver melding OneUptime publiserer for prosjektet: En Teams-administrator blokkerte appen (`403 BotDisabledByAdmin`), eller tilkoblingen mistet tilgangen sin (`403`, eller en `401` fra Microsoft Graph). OneUptime oppdager det ved den første meldingen Microsoft avviser. Prosjekteier og Prosjektadministrator får én e-post hver gang det skjer, og **Oppsettets helse** viser det. Opphev blokkeringen av appen i Teams-administrasjonssenteret hvis den ble blokkert, og trykk deretter **Koble til på nytt** på kortet, som ber en Microsoft 365-administrator om samtykke igjen: Varslingsreglene beholdes. Når Bot Framework avviser serverens egen bot (`401`, `BotNotRegistered`), mislykkes meldingene til alle prosjekter, og det hjelper ikke å koble til på nytt: Kortet blir som det er, og OneUptime-tilstand i Admin Dashboard sier hva serverens administratorer må rette.

En regel der teamet eller kanalen avviser meldingene, fordi appen ikke er i teamet eller kanalen ble slettet, sier **Fungerer ikke** på kortet sitt og i **Varsling Regler**, med hva Microsoft sa. Legg appen til i teamet, eller velg en annen kanal i regelen. Den neste meldingen som går ut der, fjerner merket, og det samme gjør det å redigere regelen. At Microsoft er opptatt (`429`, `503`), markerer ingenting.
:::

:::details Microsoft Teams ble ikke koblet til
Når Microsoft sender deg tilbake uten en tilkobling, sier siden du startet fra **Microsoft Teams ble ikke koblet til**, og én setning sier hvorfor: du mangler tillatelsen, lenken var brukt eller utløpt, du logget på en annen Microsoft 365-organisasjon, eller organisasjonen din har ingen team ennå. Se [Tilkoblingen ble ikke fullført](/docs/self-hosted/microsoft-teams-integration#tilkoblingen-ble-ikke-fullført) for hver setning og hva du skal gjøre.
:::

:::details Boten sier at kontoen min ikke er koblet til
Trykk på **Connect Microsoft Teams account** i svaret fra boten for å koble den til i ett trinn, eller koble den til under **Brukerinnstillinger** > **Arbeidsområde** > **Microsoft Teams** med **Connect my account with Microsoft Teams**. Uansett logger du på organisasjonen prosjektet er koblet til, som gjest hvis du er gjest der. Er du gjest og har tidligere koblet til kontoen til din egen organisasjon, kobler du den til på nytt.
:::

:::details Microsoft sier at den valgte kontoen ikke finnes i leietakeren
Hver Microsoft-pålogging for et prosjekt går til Microsoft 365-organisasjonen prosjektet er koblet til, som kortet **Admin Consent Completed** nevner. En konto som ikke er i den organisasjonen, stopper Microsoft på sin egen side (`AADSTS50020`), og du blir ikke sendt tilbake. Logg på med kontoen din i den organisasjonen. For å koble prosjektet til din organisasjon i stedet velger du **Connect a Different Organization** i menyen på det kortet og ber en Microsoft 365-administrator i organisasjonen din om å gi samtykke.
:::

:::details Alle varslinger mislykkes på en selvdriftet server
Teams-appen som er installert i teamene dine, må være pakken serveren din bygde, og Microsoft må kunne nå serverens bot-endepunkt. Se feilsøkingen i [Microsoft Teams-integrasjon](/docs/self-hosted/microsoft-teams-integration#feilsøking).
:::

## Neste steg

:::cards
- [Slack](/docs/workspace-connections/slack): De samme varslingene og handlingene i Slack.
- [Videosamtaler](/docs/workspace-connections/video-calls): Gi hver hendelse en samtale, publisert med oppdateringene.
- [Microsoft Teams-integrasjon](/docs/self-hosted/microsoft-teams-integration): Sett opp Teams-boten på en selvdriftet server.
- [Opprette en hendelse](/docs/incidents/declaring-incidents): Alle måtene en hendelse starter på, og hva som kjører når den gjør det.
:::

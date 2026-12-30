# Statusside – ressurser og grupper

En ressurs er én rad på statussiden din: en monitor eller en monitorgruppe, med et navn kundene dine forstår, gjeldende status og, hvis du vil, oppetid og historikk. Grupper er seksjoner som inneholder ressurser, slik at en side med førti monitorer leses som «API», «Webapp» og «Datapipeline» i stedet for én endeløs liste. Du bygger begge på én skjerm: åpne en statusside og velg **Ressurser** i sidemenyen.

> [!TIP]
> Ny her? Følg guiden først: [Publiser en statusside](/docs/guides/status-page).

:::cards
- [Legg til en monitor](#legg-til-en-monitor): Sett en monitor på siden, med navnet besøkende leser.
- [Grupper](#grupper): Del siden opp i seksjoner, og nøst dem.
- [Monitorregler](#legg-til-monitorer-automatisk-med-monitorregler): La en regel legge til alle samsvarende monitorer for deg.
- [Monitorgrupperegler](#legg-til-monitorgrupper-automatisk-med-monitorgrupperegler): La en regel legge til alle samsvarende monitorgrupper for deg.
- [Importer grupper fra CSV](#import-av-grupper-fra-csv): Bygg et dypt hierarki på én gang.
:::

Besøkende avgjør ut fra disse radene om «det er meg eller dem», så gi dem navnene kundene bruker om produktet ditt: **Checkout API**, ikke `prod-checkout-lb-healthcheck-us-east-1`.

## Slik beveger en status seg opp siden

Hver rad viser gjeldende status for monitoren sin. Hvert nivå over den viser den verste statusen for alt under, der den verste statusen er den med høyest prioritet blant monitorstatusene i prosjektet ditt.

```mermaid title="Slik når en monitors status toppen av siden"
flowchart TB
    subgraph Rows["Ressursrader"]
        direction LR
        M["Monitor:<br/>sin egen status"]
        MG["Monitorgruppe:<br/>den verste av monitorene"]
    end
    Rows --> G["Gruppeoverskrift:<br/>verste status under"]
    G --> P["Overordnet gruppe:<br/>verste status under"]
    Rows --> O["Banner med samlet status:<br/>verste status på siden"]
```

En ressurs avgjør mer enn fargen på raden sin:

- **Arkiverte monitorer vises ikke.** En arkivert monitor sjekkes ikke lenger, så den siste statusen er frosset; siden utelater raden (og utelater den fra statusen til en monitorgruppe) i stedet for å vise den frosne statusen som om den var gjeldende. Raden beholdes, så når monitoren tas ut av arkivet, kommer den rett tilbake.
- **En monitor med overvåking slått av vises som Ikke overvåket.** Ingenting sjekker den, så statusen den sist hadde, sier ingenting nå: raden viser **Ikke overvåket** i grått og teller verken for gruppen over den eller for banneret med den samlede statusen. Historikkstolpene beholder historikken frem til overvåkingen ble slått av, og utelater tiden etterpå: en dag den var slått av, viser **Ikke overvåket** i stedet for ingen data, og en dag den var slått av en del av, sier hvor lenge. En monitorgruppe teller bare monitorene med overvåking slått på, og viser **Ikke overvåket** når den er slått av for alle; stolpene og oppetiden utelater for hver monitor tiden med overvåking slått av, og en dag den var slått av for alle, viser også **Ikke overvåket**. Når ingenting på siden overvåkes, sier banneret det. Søylene og oppetiden utelater på samme måte tiden en hendelse erklært for hånd eller en vedlikeholdshendelse holdt en monitor på pause uten å sette den i en status: statusen var bare det den siste sjekken så, og en dag en slik pause utelot, viser **Satt på pause av en hendelse** eller **Satt på pause for planlagt vedlikehold** i stedet for **Ikke overvåket**. En pause fra en hendelse eller en vedlikeholdshendelse som satte monitoren i en status, teller som den statusen. Se [Overvåking mens en hendelse er åpen](/docs/incidents/declaring-incidents#overvåking-mens-en-hendelse-er-åpen) og [Hva en hendelse påvirker](/docs/scheduled-maintenance/index#hva-en-hendelse-påvirker).
- **En monitor som ingenting har sjekket ennå, vises som Ikke overvåket ennå.** Hver monitor starter med en status som sier at den er i drift, så frem til den første sjekken kommer tilbake, viser raden **Ikke overvåket ennå** i grått i stedet for den statusen, og teller verken for gruppen over den eller for banneret med den samlede statusen. En monitorgruppe holder monitorene som ingenting har sjekket ennå, utenfor statusen sin, og viser **Ikke overvåket ennå** når ingen av dem er sjekket. Historikkstolpene og oppetiden starter også ved den første sjekken: en dag før den viser ingen data, ikke en dag i drift, og en ressurs som ingenting har sjekket ennå, viser en tankestrek som oppetid og holdes utenfor oppetiden til gruppen over den og den samlede oppetidsprosenten. En status som en hendelse eller en person satte før den første sjekken, vises og telles med i oppetiden som den er. Når ingenting på siden er sjekket ennå, sier banneret det.
- **Ressurser avgjør hvilke hendelser siden viser.** En hendelse vises her, og sidens abonnenter får høre om den, når en av hendelsens monitorer er en ressurs på siden, direkte eller via en monitorgruppe. Sett den samme monitoren på flere sider, og hendelsene når alle, med mindre en hendelse er begrenset til noen av de sidene. Se [Én statusside per målgruppe](/docs/status-pages/one-status-page-per-audience).
- **En rad for en monitorgruppe står for alle monitorene i den, også for abonnenter.** På en side som lar abonnenter velge ressurser, får den som abonnerer på en monitorgruppe, høre om hendelser, vedlikeholdshendelser og kunngjøringer for alle monitorer i gruppen, som om vedkommende hadde valgt den monitoren. Se [Abonnenter og kunngjøringer](/docs/status-pages/subscribers#la-abonnentene-velge-ressurser-og-hendelsestyper).

## Skjermen Ressurser

Elementet heter **Ressurser** i prosjekter der monitorgrupper er slått på, og **Monitorer** i de andre; det er den samme skjermen. Grupper hadde tidligere en egen side, og den gamle adressen `/groups` åpner nå denne skjermen.

Skjermen er delt i to:

| Del | Hva den inneholder |
| ---- | ------------- |
| **Gruppenavigator** (til venstre) | Alle gruppene på siden som et tre, med feltet **Søk i grupper...** over og en telling under, som `3 groups · 12 resources`. En lang liste slutter med knappen **Show N more of M**. |
| **Øverst på siden** | Navigatorens første rad: ressurser uten gruppe, som besøkende ser først, over alle grupper. På en side uten grupper heter det høyre panelet i stedet **Alle ressurser**. |
| **Ressurspanel** (til høyre) | Ressursene i den valgte gruppen. Overskriften inneholder **Rediger gruppe**, hovedknappen **Legg til monitor** og menyen **Flere handlinger**. |
| Kortets overskrift | **Ny gruppe** og en meny med tre prikker med **Importer grupper fra CSV** og **Oppdater**. |

**Tomme tilstander forteller deg hva du skal gjøre.** En tom gruppe viser **Ingen monitorer her ennå** med **Legg til monitor**, **Legg til flere** og, bare så lenge siden ikke har noen grupper, **Opprett en gruppe**. Et søk uten treff viser **Ingen ressurser samsvarer med søket ditt**.

## Legg til en monitor

:::steps
### Velg hvor raden skal stå

Velg i gruppenavigatoren gruppen ressursen hører til i, eller **Øverst på siden** for en rad uten gruppe.

### Klikk på Legg til monitor

Dialogen **Add a monitor to {group}** åpnes. Den består av én side.

### Velg monitoren

Velg den i **Monitor** (plassholder **Velg monitor**). **Visningsnavn**, teksten besøkende leser, fylles ut med monitorens navn og følger med når du velger en annen monitor, til du skriver et eget navn. Det lagres atskilt fra monitorens eget navn, så å endre det her endrer ingenting i overvåkingen.

### Angi visningsalternativene, hvis du vil

**Flere felt** er slått sammen. Det inneholder **Beskrivelse** (valgfri markdown vist under raden, fin for en setning som forklarer hva tjenesten faktisk gjør; et bilde i den vises til alle besøkende) og [visningsalternativene](#visningsalternativer-for-en-ressurs). La det være lukket, så får ressursen standardverdiene deres.

### Lagre ressursen

Klikk på **Legg til monitor**. Raden vises i gruppen og på statussiden.
:::

I en rutenettgruppe ber dialogen også om raden og kolonnen monitoren skal stå i, over **Flere felt**; se [Listeoppsett eller rutenettoppsett](#listeoppsett-eller-rutenettoppsett).

> [!TIP]
> For å vise flere sjekker som én rad legger du til en [monitorgruppe](/docs/monitor/monitor-groups). Med bryteren **Monitorgrupper** slått på (**Prosjektinnstillinger** > **Grunnleggende** > **Produkter**, som lagres så snart du slår den om) står det en lenke under nedtrekkslisten: **Legg heller til en monitorgruppe.** Klikk på den, så blir **Monitor** til **Monitorgruppe** (**Velg monitorgruppe**); **Legg heller til en monitor.** bytter tilbake.

**Rediger ressurs**, blyanten på en rad, åpner på det raden viser: en monitorgruppes rad på **Monitorgruppe**, med gruppen valgt, og en monitors rad på **Monitor**. Med bryteren **Monitorgrupper** slått på lyder lenken under nedtrekkslisten **Vis heller en monitor.** på en gruppes rad og **Vis heller en monitorgruppe.** på en monitors. Den bytter nedtrekkslisten bare i den dialogen, og når du lagrer, viser raden det du valgte i stedet. **Visningsnavn** følger det nye valget så lenge det fortsatt er navnet på det raden viste, og blir som det er når du har gitt raden nytt navn. I listen sier en gruppes rad, der visningsnavnet er gruppens eget, **Samme som navnet på monitorgruppen**.

### Legg til flere på én gang

**Legg til flere** (også **Legg til flere monitorer** i menyen **Flere handlinger**) åpner **Legg til flere monitorer**. Den er også én side: en flervalgsliste **Monitorer**, deretter de samme sammenslåtte **Flere felt**, der visningsalternativene gjelder for hver monitor du velger. Hver ressurs får visningsnavn og beskrivelse fra monitoren sin, og **Legg til monitorer** legger til alle. Det er den raskeste måten å fylle en ny side på.

Flervalgslisten har fanen **Etiketter**: klikk på en etikett, så velges alle monitorer med den på én gang.

Monitorgrupper legges til på samme måte. Når bryteren **Monitorgrupper** er på, har **Flere handlinger** også **Legg til flere monitorgrupper**, som åpner **Legg til flere monitorgrupper**: en flervalgsliste **Monitorgrupper**, deretter de samme sammenslåtte **Flere felt**. Hver ressurs får visningsnavn og beskrivelse fra monitorgruppen sin, og **Legg til monitorgrupper** legger til alle; en monitorgruppe som allerede er på siden, blir stående som den er og står under **Allerede lagt til**. Lenken under flervalgslisten, **Legg heller til monitorgrupper.** eller **Legg heller til monitorer.**, bytter mellom de to dialogene og beholder visningsalternativene du har valgt. I en tom gruppe åpner **Legg til flere** med monitorgrupper når **Legg til monitor** er byttet til dem.

### Det er trygt å legge til etter etikett to ganger

En statusside viser en monitor én gang. Tillegg er idempotent, så når du velger den samme etiketten igjen etter å ha gitt noen nye monitorer den, legges bare de nye til: monitorene som allerede er på siden, forblir nøyaktig som de er, med visningsnavnet og alternativene du ga dem.

Sammendraget etter tillegget av flere sier det samme: monitorer som ble lagt til, står under **Lagt til**, og de som allerede var der, under **Allerede lagt til**. Ingenting rapporteres som en feil, og ingenting skrives for dem.

Den samme regelen gjelder overalt ellers der en ressurs opprettes. Å legge til en monitor som allerede er på siden, fra skjemaet for én monitor, eller å la en eksisterende ressurs peke på den fra redigeringsskjemaet, avvises med *"This monitor is already added to this status page"*, også når den eksisterende ressursen står i en annen gruppe, for en besøkende ville fortsatt sett monitoren to ganger. For å vise en monitor i en annen gruppe sletter du ressursen den allerede har, og legger den til der du vil ha den.

En ressurs viser én monitor eller én monitorgruppe, aldri begge og aldri ingen av dem. Å rette en ressurs mot den ene tømmer den andre, så å flytte en rad fra en monitor til en monitorgruppe er én endring. Gjennom API-et avvises en ressurs som nevner begge med *"A status page resource shows a monitor or a monitor group, not both. Send one of them."*, og en som ikke nevner noen av dem, eller en endring som ville la den stå uten noen av dem, med *"A status page resource needs a monitor or a monitor group to show"*.

## Visningsalternativer for en ressurs

Seksjonen **Flere felt** er den samme i skjemaet for én monitor og i dialogen for flere. Den starter sammenslått i begge, og også i **Rediger ressurs**, der den sammenslåtte overskriften viser hva i den som ikke står på standardverdien. Alt her gjelder per ressurs: to rader i samme gruppe kan være satt opp ulikt.

| Felt | Standard | Hva det gjør |
| ----- | ------- | ------------ |
| **Verktøytips** (`displayTooltip`) | Tom | Vises som verktøytips ved siden av ressursen på statussiden din. Bruk det for omfanget: «Kunder i USA og EU». |
| **Vis gjeldende ressursstatus** (`showCurrentStatus`) | På | Viser gjeldende status, som i drift, redusert eller offline, ved siden av raden. |
| **Vis oppetid %** (`showUptimePercent`) | Av | Viser en oppetidsprosent ved siden av ressursen. |
| **Velg presisjon for oppetid** (`uptimePercentPrecision`) | Én desimal | Vises når **Vis oppetid %** er slått på, og er da påkrevd. |
| **Vis statushistorikkdiagram** (`showStatusHistoryChart`) | På | Viser ressursens daglige søyler med oppetidshistorikk. |

**Visningsnavn** (`displayName`) og **Beskrivelse** (`displayDescription`) er også bare for visning: de endrer aldri selve monitoren.

## Oppetidsprosenter og historikkdiagrammer

**Vis oppetid %** og **Vis statushistorikkdiagram** leser begge én innstilling for hele siden: hvor mange dager de dekker. Det er **Oppetidshistorikk** på kortet **Hva statussiden din viser** under **Statussider → siden din → Avansert → Innstillinger**. Den godtar 1 til 90 dager og er 90 som standard. Slå altså på bryterne per ressurs, og angi vinduet én gang for hele siden.

**Presisjon er et skjønnsspørsmål.** **Velg presisjon for oppetid** tilbyr `99% (No Decimal)`, `99.9% (One Decimal)`, `99.99% (Two Decimal)` og `99.999% (Three Decimal)`. Flere desimaler ser presise ut og inviterer til diskusjoner om den tredje; publiserer du en SLA på tre niere, så samsvar med den og ikke mer.

Grupper har sine egne utgaver av disse bryterne (se nedenfor), så en gruppe kan vise en samlet prosent mens monitorene i den holder seg stille, eller omvendt.

Fargene på historikkdiagrammets søyler angis under **Flere innstillinger** på siden **Utseende**, og hvilke monitorstatuser som teller som «nede» under **Teller som nedetid** på kortet **Hva statussiden din viser** under **Innstillinger**; begge deler er beskrevet i [Statusside – merkevare og domener](/docs/status-pages/branding-and-domains).

Hver søyle er én dag. Pek på en søyle, eller klikk på den (trykk på den på en telefon, eller trykk Enter med tastaturet), for å lese dagen: oppetiden, hvor lenge hver status varte, hendelsene som ble erklært den dagen, og det planlagte vedlikeholdet som foregikk på den, hver med en lenke til sin egen side. På en side som viser episoder, men ikke hendelser, viser dagen i stedet episoden som hver av dagens hendelser hører til, hver episode bare én gang og med en lenke til episodens side. En dag med planlagt vedlikehold har et blått bånd øverst på søylen, og mens et planlagt vedlikehold pågår, står det «Under vedlikehold» ved navnet på hver ressurs for monitorene det gjelder. Vedlikehold endrer verken fargen på en søyle eller oppetiden, som kommer fra monitorens statuser. Et vedlikehold med en **Endre monitorstatus til** teller tiden sin som den statusen: for å telle planlagt arbeid som oppe gir du det en status som ikke er en av sidens statuser under **Teller som nedetid**. Et vedlikehold uten en utelater tiden sin fra søylene og oppetiden, slik tid med overvåking slått av utelates: ingenting sjekket monitoren, så statusen den ble stående i, sier ingenting om arbeidet. En dag som den tiden fyller, viser **Satt på pause for planlagt vedlikehold** i stedet for **Ikke overvåket**. Se [Hva en hendelse påvirker](/docs/scheduled-maintenance/index#hva-en-hendelse-påvirker).

Hver søyle er en dag i leserens egen tidssone, den samme som siden viser alle andre tidspunkter i, så den siste søylen er leserens i dag. Søylen til en monitorgruppe viser hvor lenge gruppen selv var i hver status den dagen: i hvert øyeblikk har gruppen den verste statusen blant monitorene sine, så statusene for en dag summerer seg til tiden da minst én av monitorene ble sjekket, og aldri til mer enn dagen.

**Servicetid.** Oppetiden måles døgnet rundt med mindre du gir siden en servicetid, for eksempel mandag til lørdag fra 08:00 til 20:00, under **Flere innstillinger** → **Servicetid** på samme side **Innstillinger**. Hver prosent og hver søyle gjelder da bare den tiden, og en linje over ressursene forteller besøkende hvilken tid det er. Hver søyle er en dag i tidssonen til servicetiden, den samme for alle besøkende. En dag uten servicetid, for eksempel en stengt søndag eller en helligdag, har en grå søyle med teksten **Utenfor servicetiden**: verken oppe eller nede, og hendelsene den dagen vises fortsatt. Sjekker, hendelser, varsler og meldinger til abonnenter går videre døgnet rundt. SLO-er har sin egen [servicetid](/docs/slo/introduction#servicetid).

## Grupper

De fleste grupper trenger bare et navn.

:::steps
### Klikk på New Group

**Opprett ny gruppe på statussiden** åpnes: to felt og deretter to sammenslåtte seksjoner.

### Gi gruppen et navn

Skriv **Gruppenavn**: seksjonsoverskriften besøkende ser.

### Nøst den, hvis den hører til i en annen gruppe

Velg en **Overordnet gruppe**, eller la den stå på **Ingen overordnet gruppe (øverste nivå)**. **Legg til en undergruppe** i en gruppes menyer fyller ut dette for deg.

### Opprett gruppen

Klikk på **Opprett gruppe på statussiden**. Gruppen vises i navigatoren, klar for monitorer.
:::

De to feltene er **Gruppenavn** (`name`) og **Overordnet gruppe** (`parentStatusPageGroupId`). De to sammenslåtte seksjonene inneholder resten:

- **Oppsett**: den sammenslåtte overskriften sier **Liste** eller **Rutenett**. Den inneholder **Visningsmodus** og aksene til et rutenett (se [Listeoppsett eller rutenettoppsett](#listeoppsett-eller-rutenettoppsett)), og den åpner seg selv på en rutenettgruppe.
- **Flere felt**: gruppenivåets utgaver av ressursalternativene:
  - **Gruppebeskrivelse** (`description`): valgfri markdown, vist under overskriften. Et bilde i den vises til alle besøkende.
  - **Utvid på statusside som standard** (`isExpandedByDefault`): på som standard; avgjør om seksjonen starter åpen eller sammenslått for besøkende.
  - **Vis gjeldende gruppestatus** (`showCurrentStatus`): på som standard. Viser en status ved siden av gruppeoverskriften.
  - **Statusaggregering** (`statusAggregation`): **Dårligste status** som standard; avgjør hvordan gruppen slår sammen statusene til ressursene sine (**Dårligste status**, **Delvis driftsavbrudd**, **Offline-terskel** eller **Beste status**), med **Offline Threshold (%)** (`offlineThresholdPercent`) når **Offline-terskel** er valgt.
  - **Vis oppetid %** (`showUptimePercent`): av som standard, med **Velg presisjon for oppetid** når den er slått på.

For å endre en gruppe bruker du **Rediger gruppe** i panelets overskrift, eller **Edit group** i navigatorens radmeny: **Rediger gruppe på statussiden** åpnes med knappen **Lagre endringer**. Panelets overskrift viser merker for innstillingene som er slått på (**Rutenett**, **Skjult som standard**, **Oppetid %**), så du ser hvordan en gruppe er satt opp uten å åpne skjemaet.

### Administrer en gruppe

| Hvor | Handlinger |
| ----- | ------- |
| Navigatorens radmeny | **Edit group**, **Flytt opp**, **Flytt ned**, **Vis ID**, **Delete group** |
| Panelets meny **Flere handlinger** | **Rediger denne gruppen**, **Legg til en undergruppe**, **Flytt gruppen opp**, **Flytt gruppen ned**, **Vis gruppe-ID**, **Oppdater**, **Slett denne gruppen** |

En gruppe som er lagret uten navn, vises som **Gruppe uten tittel**, et godt tegn på at du mente å skrive noe.

## Nøsting av grupper

Grupper kan nøstes: angi **Overordnet gruppe** på undergruppen, eller bruk **Add a sub group inside this group** i navigatoren. Skjemaets hjelpetekst beskriver formen det er laget for (noe i retning av Forretningsenheter › Region › Marked), og hvert nivå viser samlet status og oppetid for alt under.

Når en gruppe har undergrupper, viser ressurspanelet en rad med merker **Undergrupper** som lenker rett til hver undergruppe, så du kan gå gjennom hierarkiet uten å gå tilbake til navigatoren.

Nøsting lønner seg på store sider: en vertsleverandør med regioner inne i produkter, eller en forhandler med markeder inne i forretningsenheter. På en side med tolv monitorer er ett flatt nivå vennligere.

## Listeoppsett eller rutenettoppsett

Seksjonen **Oppsett** i gruppeskjemaet angir gruppens **Visningsmodus** (`viewMode`), som endrer hvordan gruppen vises på statussiden.

| Hvis du vil… | Velg |
| --------------- | ---- |
| Vise en enkel loddrett liste over tjenester, én per rad | **Liste** (standard) |
| Vise den samme tjenesten i flere regioner eller leietakere som en matrise | **Rutenett** |

Velg **Rutenett**, så vises fire felt til:

| Felt | Hva du skal skrive inn |
| ----- | ------------- |
| **Etikett for radakse** | Navnet på raddimensjonen, plassholder `Service`. |
| **Verdier for radakse** | Radene, lagt til én om gangen med **Add Row** (plassholder `e.g. Auth`). |
| **Kolonneakseetikett** | Kolonnedimensjonen, plassholder `Region`. |
| **Kolonneakseverdier** | Kolonnene, lagt til med **Add Column** (plassholder `e.g. US-East`). |

Hver monitor i en rutenettgruppe står i en celle, så **Legg til monitor** og dialogen for flere ber om raden og kolonnen sammen med monitoren, med dine egne akseetiketter.

> [!IMPORTANT]
> Sett opp aksene før du legger til monitorer. En rutenettgruppe uten rader eller kolonner viser en melding om at det ennå ikke finnes noe sted å sette en monitor, med knappen **Sett opp rutenettet** som åpner gruppens skjema på seksjonen **Oppsett**, og gruppens knapp **Legg til monitor** er borte til du har gjort det.

## Rekkefølgen på det besøkende ser

Rekkefølgen bestemmer du selv, ikke alfabetet:

| Hva | Slik endrer du rekkefølgen |
| ---- | ----------------- |
| Ressurser i en gruppe | Dra en rad. Panelet sier det: **Dra en rad for å endre rekkefølgen besøkende ser**. |
| Grupper i forhold til hverandre | **Flytt opp** / **Flytt ned** i navigatorens radmeny, eller **Flytt gruppen opp** / **Flytt gruppen ned** i **Flere handlinger**. |
| Ressurser uten gruppe | De står i **Øverst på siden** og vises alltid over alle grupper, så legg det alle sjekker først, der. |

**To tilfeller der dra er slått av.** Et søk i feltet **Search in {group}...** slår av omorganisering (panelet sier `N of M shown · drag to reorder is off while filtering`), så tøm søket først. Og rutenettgrupper omorganiseres aldri ved å dra, fordi plassen til en monitor kommer fra raden og kolonnen.

Legg tjenesten folk spør mest om, øverst. Besøkende som kommer til siden under et avbrudd, slutter som regel å lese etter første skjermbilde.

## Legg til monitorer automatisk med monitorregler

En monitorregel legger til monitorer på siden for deg: beskriv monitorene én gang, så havner hver monitor som samsvarer, i gruppen du valgte. Du finner dem under **Regler → Monitorregler**, rett under Ressurser i sidemenyen til siden.

:::steps
### Åpne Monitor Rules

Åpne statussiden, velg **Monitorregler** i seksjonen **Regler** i sidemenyen (klikk på tittelen til seksjonen hvis den er slått sammen), og klikk på **Opprett monitorregel**.

### Angi hvilke monitorer den samsvarer med

Under **Treff** legger du til minst én betingelse på **Monitoretiketter** (en monitor med en hvilken som helst av dem samsvarer), **Monitornavn** eller **Monitorbeskrivelse**. Med to betingelser eller flere velger du om en monitor må oppfylle alle eller bare én. De to mønstrene godtar et regulært uttrykk uten forskjell på store og små bokstaver (`^api-.*`) eller et jokertegn `*` (`*checkout*`); `.*` samsvarer med alle monitorer.

### Velg gruppen

Under **Gruppe** velger du **Legg til monitorer i**, eller du lar det stå tomt for å legge til monitorene øverst på siden. Regelens **Navn** fylles ut fra den, for eksempel "Legg til monitorer i Nettsted", til du skriver inn ditt eget navn. **Flere felt** har de samme visningsalternativene som for en ressurs og regelens **Beskrivelse**; på en regel starter **Vis oppetid %** slått på.

### Lagre regelen

Regelen kjøres med en gang mot alle monitorer som allerede finnes, og listen viser under **Legger til monitorer i** gruppen den legger til monitorer i. En ny regel er slått på: bryteren **Aktivert** finnes i redigeringsskjemaet.
:::

Etter det kjøres en regel på nytt for en monitor hver gang en opprettes, eller når etikettene, navnet eller beskrivelsen endres. En regel fjerner bare ressursene den selv har lagt til: å slå den av eller slette den fjerner dem fra siden, og en monitor du har lagt til for hånd, røres aldri. En monitor som allerede er på siden, legges aldri til to ganger.

## Legg til monitorgrupper automatisk med monitorgrupperegler

Der prosjektet ditt har monitorgrupper slått på, gjør en monitorgrupperegel for monitorgrupper det en monitorregel gjør for monitorer: hver monitorgruppe som samsvarer, legges til som én rad i gruppen du valgte. Du finner dem under **Regler → Monitorgrupperegler**, under Monitorregler i sidemenyen til siden.

:::steps
### Åpne Monitor Group Rules

Åpne statussiden, velg **Monitorgrupperegler** i seksjonen **Regler** i sidemenyen, og klikk på **Opprett monitorgrupperegel**.

### Angi hvilke monitorgrupper den samsvarer med

Under **Treff** legger du til minst én betingelse på **Monitorgruppeetiketter** (en monitorgruppe med en hvilken som helst av dem samsvarer) eller **Navn på monitorgruppe**. Navnet godtar et regulært uttrykk uten forskjell på store og små bokstaver (`^team-.*`) eller et jokertegn `*` (`*checkout*`); `.*` samsvarer med alle monitorgrupper.

### Velg hvor monitorgruppene skal

Under **Gruppe** velger du **Legg til monitorgrupper i**, eller du lar det stå tomt for å legge til monitorgruppene øverst på siden. Regelens **Navn** fylles ut fra den, for eksempel "Legg til monitorgrupper i Nettsted". **Flere felt** har de samme visningsalternativene som for en monitorregel.

### Lagre monitorgrupperegelen

Regelen kjøres med en gang mot alle monitorgrupper som allerede finnes. Hver rad den legger til, får navnet til monitorgruppen sin.
:::

Etter det kjøres en regel på nytt for en monitorgruppe hver gang en opprettes, eller når etikettene eller navnet endres. Som med monitorregler fjerner en regel bare radene den selv har lagt til, og en monitorgruppe som allerede er på siden, legges aldri til to ganger. I Terraform er regelen ressursen `oneuptime_status_page_monitor_group_rule`, og en rad den har lagt til, viser til den i `status_page_monitor_group_rule_id`.

## Import av grupper fra CSV

Det er tungvint å bygge et dypt hierarki for hånd. **Importer grupper fra CSV** i kortoverskriftens meny med tre prikker åpner dialogen **Importer grupper fra CSV**.

:::steps
### Last ned malen

Klikk på **Last ned CSV-mal** for å hente `status-page-groups-template.csv`.

### Fyll den ut

Én rad per gruppe. Bare `name` er påkrevd; kolonnene står nedenfor.

### Last opp og forhåndsvis

Klikk på **Velg CSV-fil**, velg filen din, og deretter **Forhåndsvis import** for å sjekke hva som blir opprettet før noe skrives.

### Importer

Kjør importen. Tabellen **Importresultater** viser hver rad som **Opprettet**, **Mislyktes** eller **Hoppet over**, med årsaken, så en feil rad aldri forsvinner i stillhet.
:::

| Kolonne | Hva den angir |
| ------ | ------------ |
| `name` | Gruppens navn. Påkrevd. |
| `parentName` | Navnet på gruppen denne er nøstet i. |
| `description` | Gruppens beskrivelse. |
| `isExpandedByDefault` | Om seksjonen starter åpen for besøkende. |
| `showCurrentStatus` | Om en status vises ved siden av gruppeoverskriften. |
| `showUptimePercent` | Om en oppetidsprosent vises ved siden av gruppen. |
| `uptimePercentPrecision` | Hvor mange desimaler prosenten bruker. |
| `viewMode` | `List` eller `Grid`. |
| `rowAxisLabel` | Navnet på raddimensjonen, for en rutenettgruppe. |
| `rowAxisValues` | Radverdiene, for en rutenettgruppe. |
| `columnAxisLabel` | Navnet på kolonnedimensjonen, for en rutenettgruppe. |
| `columnAxisValues` | Kolonneverdiene, for en rutenettgruppe. |
| `statusAggregation` | `Worst Status`, `Partial Outage`, `Threshold` eller `Best Status`. |
| `offlineThresholdPercent` | Offline-prosent (1 til 100), når `statusAggregation` er `Threshold`. |

Importen oppretter grupper, ikke ressurser: legg til monitorer etterpå med **Legg til monitor**, **Legg til flere** eller en monitorregel.

## Feilsøking

:::details "This monitor is already added to this status page"
En side viser hver monitor én gang, også på tvers av grupper. Monitoren har allerede en ressurs, kanskje i en annen gruppe eller lagt til av en monitorregel. Søk etter den i navigatoren, slett den ressursen, og legg til monitoren der du vil ha den.
:::

:::details "A status page resource needs a monitor or a monitor group to show"
API-et, Terraform eller et skript sendte en ressurs uten monitor og uten monitorgruppe, eller en endring som tømmer det den viser. Send `monitorId` eller `monitorGroupId`, en av de to. For å rette en ressurs mot den andre typen sender du den nye i samme endring: den gamle tømmes. Ressurser som ikke viste noen av dem før denne regelen, ble aldri vist til besøkende, og en oppgradering sletter dem.
:::

:::details En monitor jeg la til, vises ikke på statussiden
Sjekk om monitoren er arkivert: raden til en arkivert monitor utelates til du tar den ut av arkivet. Sjekk også gruppen: en gruppe som er satt til å starte sammenslått (**Utvid på statusside som standard** slått av), skjuler radene sine til en besøkende åpner den.
:::

:::details Det finnes ingen knapp Legg til monitor i en rutenettgruppe
Rutenettet har ennå ingen rader eller kolonner. Klikk på **Sett opp rutenettet**, legg til akseverdiene i seksjonen **Oppsett**, så kommer **Legg til monitor** tilbake.
:::

:::details Jeg kan ikke dra rader
Tøm feltet **Search in {group}...**: omorganisering er slått av mens panelet er filtrert. Rutenettgrupper omorganiseres aldri ved å dra.
:::

## Neste steg

:::cards
- [Statusside – merkevare og domener](/docs/status-pages/branding-and-domains): Logo, favicon, historikkdiagrammets farger og ditt eget domene.
- [Abonnenter og kunngjøringer](/docs/status-pages/subscribers): Hvem som får beskjed når disse ressursene endrer seg.
- [Én statusside per målgruppe](/docs/status-pages/one-status-page-per-audience): Den samme monitoren på mange sider, og en hendelse som bare når noen av dem.
- [Offentlig API](/docs/status-pages/public-api): Les ressurser, grupper og oppetid som JSON.
:::

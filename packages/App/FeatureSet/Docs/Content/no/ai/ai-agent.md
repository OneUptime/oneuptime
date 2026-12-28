# Kode

Kode er der du ber OneUptime AI om å jobbe i repositoriene dine, slik du ville bedt en kodeagent: rette en feil, skrive tester, forklare koden, gjøre en endring. Kode åpner på feltet der du spør, med repositoriet og branchen valgt i det og alle oppgavene under det; siden til en oppgave er en samtale du kan svare i. OneUptime starter også oppgaver på egen hånd, fra unntak, spor og undersøkelser. En [Runner](/docs/runbooks/agents) kloner repositoriet, skriver endringen på en ny branch, bygger og tester den og åpner en pull request. En person gjennomgår og merger hver eneste en: Runneren kan pushe brancher og åpne pull requests, ingenting mer.

:::cards
- [Be AI om noe i et repositorium](#be-ai-om-noe-i-et-repositorium): En forespørsel med dine egne ord, med konteksten den trenger.
- [Samtalen til en oppgave](#samtalen-til-en-oppgave): Hva AI gjorde, hva den endret, og svaret ditt.
- [Slik går en rettingskjøring](#slik-går-en-rettingskjøring): Fra et klikk til en pull request, steg for steg.
- [Hvor rettingsoppgaver starter](#hvor-rettingsoppgaver-starter): Oppgavene OneUptime starter, og hva hver pull request gjør.
- [Produksjonstelemetri i en retting](#produksjonstelemetri-i-en-retting): Hva en retting leser fra produksjonen mens den skriver endringen.
- [Produksjonsgjennomgang av pull requests](#produksjonsgjennomgang-av-pull-requests): Hva produksjonen sier om koden hver pull request endrer.
- [Koble til et repositorium](#koble-til-et-repositorium): GitHub, GitLab, Forgejo eller Gitea, eller en hvilken som helst Git-server.
- [Før du begynner](#før-du-begynner): En modell, et tilkoblet repositorium og en Runner.
- [Når en retting mislykkes](#når-en-retting-mislykkes): Hva som skjer med en kjøring som feiler, stopper opp eller venter.
:::

> [!TIP]
> Du kan også starte dette fra GitHub. Nevn OneUptime GitHub App i en issue eller en pull request, så implementerer, reviderer eller gjennomgår den der og da: se [GitHub App](/docs/ai/github-app). Det er den samme agenten, den samme Runneren og de samme grensene; bare utløseren er en annen.

## Be AI om noe i et repositorium

:::steps
### Åpne Kode

Åpne **Produkter → Kode**. Kode åpner på **Hva skal AI gjøre?**: feltet der du spør, med alle oppgavene under, de nyeste først; filtrer dem etter hvordan det står til med dem, hvert filter med sitt antall, eller søk etter dem på tittel eller nummer. Finnes det ikke noe repositorium ennå, tilbyr Kode i stedet **Koble til GitHub**, med GitLab, Forgejo eller Gitea og alle Git-servere under (se [Koble til et repositorium](#koble-til-et-repositorium)). **Repositorier** i sidemenyen viser repositoriene AI kan jobbe i, og samler dem OneUptime ikke lenger når, under **Ikke tilkoblet**. Siden til hvert repositorium har det samme feltet for det repositoriet. På begge sidene kan du krysse av oppgaver som mislyktes eller ble stoppet, i repositoriene der du kan be AI om noe, og prøve alle på nytt med **Prøv valgte på nytt**; en oppgave som ikke kan prøves på nytt, sier hvorfor.

### Velg repositoriet og branchen

Feltet starter på repositoriet du valgte sist. Velg et annet i den nederste raden, og ved siden av branchen oppgaven starter fra: repositoriets hovedbranch, merket **Standard**, til du velger en annen. AI lager sin branch fra den du velger, og åpner sin pull request mot den.

### Si hva du vil

Skriv endringen, feilen eller spørsmålet med dine egne ord. Inntil noe er spurt om, foreslår Kode noen under **Prøv å spørre**.

### Legg til kontekst

Klikk på **Legg til kontekst** for å gi AI det den trenger: en fil eller mappe i repositoriet, et notat, en lenke eller en post i prosjektet. OneUptime leser hver post når du sender forespørselen, med dine tillatelser, og tar vare på det AI fikk.

### Start oppgaven

Klikk på **Start oppgave**, eller trykk Enter. Oppgavens side åpnes, og arbeidet til AI vises der mens det skjer.
:::

| Kontekst | Hva AI får |
| --- | --- |
| **Fil eller mappe** | En sti i repositoriet, som AI leser først. |
| **Notat** | Tekst du limer inn: en feil, en spesifikasjon, en logglinje. |
| **Lenke** | En nettadresse, som referanse. |
| **Hendelse** eller **Varsel** | Tilstanden, beskrivelsen og rotårsaken, slik de er når du sender forespørselen. |
| **Unntak** | Meldingen og stack tracen. |
| **Monitor** | Typen, statusen og beskrivelsen. |
| **Spor** | Spanene: navnene, tidene og feilene deres. |
| **Logger** | De siste 20 logglinjene som inneholder søket ditt, fra den siste timen, dagen eller uken. |
| **Ytelsesprofil** | Hvor tiden til en funksjon går i profilene til tjenesten dens: hvem som kaller den, hva den kaller og de varmeste linjene. |

En forespørsel bærer høyst 10 kontekstelementer. Tokener, nøkler, passord, e-postadresser, telefonnumre og Social Security-numre i det OneUptime leser, sladdes før AI ser dem, som overalt der OneUptime AI leser dataene dine.

## Samtalen til en oppgave

Siden til en oppgave er en samtale: hva det ble spurt om og konteksten som ble lagt til, deretter turen til AI – stegene den tar mens den tar dem (filene den leste og redigerte, hva den søkte etter, kommandoene den kjørte), svaret, filene den endret med diffen deres, og pull requesten. Øverst på siden står det hvor oppgaven jobber (repositoriet og branchen den startet fra), hvor mange filer og linjer den endret, hvor lenge AI har jobbet med den, med en knapp til pull requesten, og hvordan det står til med oppgaven:

| Tilstand | Hva det betyr |
| --- | --- |
| **I kø** | Den venter på at en Runner tar den. |
| **Prøver på nytt** | En tur som AI prøver på nytt av seg selv, sier hvilket forsøk som kommer neste gang, og når; **Prøv igjen nå** starter den med en gang. |
| **Jobber…** | AI jobber med den. **Stopp** stopper den; det den har pushet, blir liggende på branchen. |
| **Venter på deg** | AI har stilt et spørsmål. Svar på det i feltet nedenfor. |
| **Ferdig** | AI er ferdig: svaret, og pull requesten når den endret kode. |
| **Mislyktes** | Turen kunne ikke fullføres, og sier hvorfor, og etter hvor mange forsøk når AI prøvde den på nytt av seg selv. **Prøv igjen** ber om det samme på nytt. En retting som OneUptime startet, blir bedt om på nytt med det den startet fra, med mindre den kanskje allerede har pushet en branch eller åpnet en pull request: da sier turen det i stedet. |
| **Stoppet** | Noen stoppet den. **Prøv igjen** ber om det samme på nytt. |

For å følge opp skriver du i feltet nederst, som blir synlig mens samtalen ruller: svar AI, legg til kontekst eller be om endringer. Hvert svar er neste tur i samme oppgave: den jobber på samme branch og pusher til samme pull request så lenge den er åpen. En oppgave tar én tur om gangen, så feltet venter mens AI jobber. **Logg** for hver tur er den ordrette oversikten over hva den gjorde. På en oppgave med mer enn én tur bytter en velger øverst på siden **Logg** mellom turene. En oppgave med mer enn 200 turer viser den første turen og de nyeste 199, med en linje imellom som sier hvor mange tidligere turer som ikke vises. Øverst på siden telles fortsatt hver tur. **Vis tidligere turer**, under den linjen, viser de 50 turene før dem som vises, hver gang du trykker på den, og velgeren på siden **Logg** viser dem også. En oppgave åpnes øverst; mens den nyeste turen er ute av syne, tar **Gå til nyeste** over feltet deg dit.

Den som kan lese et repositorium, leser oppgavene i det. Å be AI om noe, svare og stoppe en oppgave krever tillatelse til å redigere repositoriet, og det samme gjør det å se diffen til en endring: alle andre ser hvilke filer som er endret. Oppgavene OneUptime starter på egen hånd (nedenfor), står også i repositoriet sitt, som samtaler du kan svare i.

En oppgave om en privat hendelse eller et privat varsel, startet fra undersøkelsen av den eller fra en av rettelsene til den, leses med svarene og pull requesten sin bare av dem som får lese posten, og når posten er slettet, bare av Prosjekteiere og Prosjektadministratorer. En oppgave om et unntak, en AI-innsikt eller en tjenestes logger, spor eller ytelse leses av dem som får lese tjenesten eller den andre ressursen den handler om, og når unntaket eller innsikten er slettet, bare av Prosjekteiere og Prosjektadministratorer. Det samme gjelder en oppgave der forespørselen eller svarene bærer et unntak, en monitor eller en tjenestes logger eller ytelsesprofil. Det OneUptime AI senere gjør på pull requesten fra en av disse oppgavene, for eksempel en gjennomgang eller en revisjon, leses av de samme personene. For alle andre utelater repositoriets lister, filtre, søk og tellinger den. Se [Private hendelser, varsler og episoder](/docs/permissions/index#private-hendelser-varsler-og-episoder).

Det samme gjelder en oppgave som inneholder en privat hendelse eller et privat varsel: en det ble bedt om med den som kontekst, en et svar la den til i, og oppgaven til et handlingspunkt fra en etteranalyse. En oppgave som inneholder flere, leses bare av dem som får lese alle. Dialogen som legger til en hendelse eller et varsel i en forespørsel, sier det.

## Slik går en rettingskjøring

```mermaid title="Fra et klikk til en pull request"
flowchart TB
    S["En forespørsel, en<br/>knapp eller en utløser"] --> Q["En rettingsoppgave<br/>settes i kø"]
    Q --> R["Repositoriets Runner<br/>plukker den opp"]
    R --> C["Den kloner repositoriet<br/>og lager en branch"]
    C --> A["Kodeagenten<br/>skriver endringen"]
    A -->|"på din egen Runner"| V["Den bygger og tester<br/>endringen slik<br/>AGENTS.md sier"]
    V -->|"en feil"| A
    V --> P["Commit, push og<br/>åpne en pull request"]
    A -->|"på Global Runner"| P
    P --> H["En person gjennomgår<br/>og merger den"]
```

1. Du klikker **Start oppgave** i Kode, eller **Fiks med AI** på et uløst unntak, eller en annen knapp eller utløser starter en oppgave (se [Hvor rettingsoppgaver starter](#hvor-rettingsoppgaver-starter)).
2. Oppgaven settes i kø på repositoriet sitt, og Runneren som repositoriet jobber på, tar den: den det velger, ellers prosjektets standard-Runner, ellers en global Runner (se [Velg repositoriets Runner](#velg-repositoriets-runner)).
3. Runneren henter oppgavens kontekst. For en forespørsel er det ordene, konteksten som ble lagt til, og samtalen så langt; for et unntak typen, meldingen og stack tracen.
4. Den kloner repositoriet til et eget arbeidsområde og lager en branch. En retting av et unntak heter `oneuptime-fix-exception-` etterfulgt av de første tegnene i kjøringens id. En forespørsel starter fra branchen som ble valgt da den ble stilt, og pull requesten åpnes mot den. Et svar jobber i stedet på branchen til oppgavens åpne pull request.
5. En kodeagent, drevet av prosjektets LLM-leverandør, leser koden og skriver endringen. OneUptime-serveren gjør LLM-kallene, slik at Runneren aldri har leverandørens API-nøkkel, og hvert kall måles og vises i AI-loggene. En retting av et unntak, et tregt spor eller en hendelse leser også fra produksjonen mens den jobber: unntakene, sporene, loggene og målingene til repositoriets tjenester (se [Produksjonstelemetri i en retting](#produksjonstelemetri-i-en-retting)).
6. På din egen Runner bygger og tester kodeagenten endringen sin slik repositoriets `AGENTS.md` sier, før noe committes, og reparerer det som feiler (se [Kontroll før pull requesten](#kontroll-før-pull-requesten)).
7. Runneren committer, pusher branchen, åpner pull requesten (for en forespørsel bare når den endret kode) og sletter arbeidsområdet.

Siden oppgaven ble startet fra, viser statusen live. Hver oppgave står i repositoriet sitt under **Produkter → Kode**: siden er samtalen, og **Logg** for hver tur har en linje for hvert LLM-kall, hver fil Runneren leste eller skrev og hver kommando den kjørte.

En kjøring gjør så mange LLM-kall og spørringer mot produksjonstelemetrien som arbeidet trenger, innenfor tidsgrensen sin: 120 minutter, med mindre prosjektet setter sin egen. Prosjektet kan holde hver kjøring til mindre i **Grenser per kjøring**, under **Flere innstillinger** på **Prosjektinnstillinger → KI → AI-funksjoner**; en kjøring som når en grense, avslutter med et sammendrag av arbeidet så langt. En Runner fra før denne utgivelsen stopper fortsatt en kjøring ved 40 LLM-kall og 100 000 utdata-tokens: oppgrader den for å fjerne disse grensene. Rettingskjøringer teller også mot prosjektets daglige AI-grenser, når prosjektet setter dem.

## Hvor rettingsoppgaver starter

| Hvor | Klikk | Pull requesten |
| --- | --- | --- |
| Et unntaks side **Fiks med AI** | **Fiks med AI** | Retter feilen bak unntaket. For en forventet feil, som ugyldig inndata, håndterer den i stedet feilen bedre: tar brukerdata ut av meldingen, validerer inndataene tidligere og merker feilen som håndtert, uten å endre oppførselen. |
| **Andre AI-oppgaver** på et unntaks side **Fiks med AI** | **Start** på **Skriv en regresjonstest** | Legger til en test som gjenskaper unntaket og feiler til feilen er rettet. |
| **Andre AI-oppgaver** på et unntaks side **Fiks med AI** | **Start** på **Rett koden** eller **Håndter feilen bedre** | Den typen retting som **Fiks med AI** ikke gjør for unntaket. |
| Trinnet **Utbedring** på en hendelses eller et varsels kort **OneUptime AI** | **Åpne pull-forespørsel med retting** | Retter rotårsaken undersøkelsen publiserte (se [Automatiske koderettinger fra undersøkelser](#automatiske-koderettinger-fra-undersøkelser)). |
| Et spor som er verdt å rette | **Fiks ytelsen med AI** | Retter det trege mønsteret som knappen nevner, som en N+1-spørring eller kall som kunne kjørt parallelt. |
| En tjenestes side **Logger** | **Forbedre logging** | Gjør tjenestens logger strukturerte, med riktig alvorlighetsgrad og knyttet til sporene, uten å endre oppførselen. |
| En tjenestes side **Spor** | **Forbedre sporing** | Legger til spans og attributter der tjenestens tracing mangler, uten å endre oppførselen. |
| En funksjon i **Profiler** | **Fiks med AI** | Får funksjonen til å gjøre det samme arbeidet med mindre tid eller minne, med profilen som bevis. |

Disse knappene vises bare der de kan starte en oppgave. Med AI slått av for prosjektet vises ingen av dem, og sidemenyen til et unntak har ingen **Fiks med AI**. **Forbedre logging** og **Forbedre sporing** vises så snart et repository er koblet til og ingenting hindrer AI i å jobbe i det (som abonnementet, oppbrukte AI-kreditter eller ingen Runner på nett), og **Fiks ytelsen med AI** bare på et spor som er verdt å rette (se [Sporutforsker](/docs/telemetry/traces-explorer)). **Fiks med AI** for en funksjon vises bare for applikasjonens egen kode som tar minst 5 % av profilens tid eller minne, eller der andelen har vokst med 3 poeng eller mer siden vinduet den sammenlignes med (se [Profiler](/docs/telemetry/profiles)).

**Åpne pull-forespørsel med retting**, **Fiks ytelsen med AI**, **Forbedre logging** og **Forbedre sporing** starter en oppgave i ditt navn, så hver av dem arbeider bare i et repositorium du får bruke i Code: et du kan lese og får be OneUptime AI arbeide i, noe som krever tillatelse til å redigere det. Får du ikke bruke noen av de tilkoblede repositoriene, får du ikke tilbud om disse knappene. Er flere av dine koblet til, og ingen av dem samsvarer med hendelsens eller varselets monitor, sporets tjeneste eller kode, eller tjenesten, spør knappen først hvilket repositorium koden ligger i, og tilbyr bare dine. Oppgaven blir i det repositoriet, også om repositoriene endres før den starter. Pull-forespørslene med rettinger som OneUptime AI åpner på egen hånd (se nedenfor), arbeider i stedet i repositoriene AI-reglene deres tillater.

For å åpne et unntaks side **Fiks med AI**, åpne unntaket under **Produkter → Observerbarhet → Unntak** og velg **Fiks med AI** i sidemenyen. Et løst eller arkivert unntak må først merkes som uløst.

OneUptime AI starter også rettingsoppgaver på egen hånd: fra en undersøkelse som finner en kodeendring, fra en som ender uten konklusjon fordi telemetri manglet, og fra AI Insights om unntak og trege spor. Hver har sin egen bryter; se [Automatiske koderettinger](/docs/ai/ai-sre#automatiske-koderettelser).

## Produksjonstelemetri i en retting

OneUptime har oversikt over hva koden din gjør i produksjon, så en retting trenger ikke å jobbe ut fra en stack trace alene. Mens kodeagenten jobber, kan den gjøre spørringer mot produksjonstelemetrien til tjenestene repositoriet hører til:

| Den leser | Til hva |
| --- | --- |
| **Unntak** | Unntaksgruppene som kastes i bestemte filer eller en funksjon: hvor ofte de siste dagene, siden hvilken release, og sporet til en nylig forekomst. |
| **Spor** | Latens- og feilprofilen til et endepunkt eller en operasjon, og spanene i ett spor. |
| **Logger** | Logglinjene til en tjeneste, etter tid, alvorlighetsgrad, tekst eller spor. |
| **Målinger** | En måling som en tjeneste rapporterer, over tid; uten navn, målingene den rapporterer. |
| **Hendelser** | Hendelser som rammet tjenestene, eller som en OneUptime-retting i dette repositoriet ble åpnet for, med rotårsaken og etteranalysen deres. |
| **Utrullinger** | Nylige utrullinger og andre endringer i tjenestene, hver med OneUptimes vurdering av om den skadet tjenesten sin. |

| Oppgave | Hva den sjekker |
| --- | --- |
| **Fiks med AI** på et unntak | Hvor ofte det kastes nå og siden hvilken release, loggene og sporet til en forekomst. |
| **Fiks ytelsen med AI** | Hvor travel og hvor treg operasjonen er på tvers av alle sporene sine, ikke bare det som ble analysert. Den endrer ingenting når operasjonen ikke lenger er treg. |
| **Åpne pull-forespørsel med retting**, og rettinger som åpnes automatisk fra undersøkelser | Utrullingene før hendelsen, feilene, loggene og de trege operasjonene i den, og om årsaken har slått til før. |
| `@oneuptime review` fra GitHub | Hva produksjonen sier om den endrede koden (se [Gjennomganger med produksjonskontekst](/docs/ai/github-app#gjennomganger-med-produksjonskontekst)). |

Beskrivelsen av pull requesten sier hva agenten spurte etter, og hva det viste. Andre oppgaver, som regresjonstester og forbedringer av logging eller sporing, gjør ingen spørringer mot produksjonen.

Hva agenten kan lese, bestemmes av OneUptime-serveren, ut fra selve oppgaven:

- **Bare lesing.** Spørringene kjører på OneUptime-serveren, aldri på Runneren, som ikke har noen påloggingsdetaljer som kan lese telemetri. Ingenting de gjør, kan endre prosjektet ditt.
- **Dette prosjektet, og bare tjenestene dette repositoriet hører til.** Du knytter dem ikke til repositoriet selv: det er tjenestene OneUptime finner dette repositoriet for, slik den finner repositoriet til en retting - stack tracene til unntakene deres går gjennom filene i det, de heter det samme som det, eller det er prosjektets eneste repositorium. Telemetrien til en annen tjeneste kan ikke leses.
- **Ingen private hendelser**, og tokener, nøkler, passord, e-postadresser, telefonnumre og Social Security-numre sladdes før agenten ser et resultat, som overalt der OneUptime AI leser dataene dine.
- **Det alle kan lese.** Det agenten finner, havner i en pull request, som folk utenfor OneUptime-rollene deres kan lese. Der et team, en egendefinert rolle eller en API-nøkkel leser tjenester eller hendelser bare etter eier eller etikett, holder agenten utenfor dem som en eier eller en etikett skiller ut, med mindre oppgaven gjelder dem.
- **Avgrenset.** Av kjøringens tidsgrense, og av **Verktøykall per kjøring** når prosjektet setter den: hver spørring er ett verktøykall.

Når ingen tjeneste kan knyttes til repositoriet, kjører oppgaven uten produksjonstelemetri, som før.

## Produksjonsgjennomgang av pull requests

OneUptime vet hva koden din gjør i produksjon, så den kan gå gjennom en pull request med det ingen ser ved å lese diffen. Slå på **Gå gjennom pull-forespørsler opp mot produksjon** under **Flere innstillinger** på siden **Innstillinger** for et repositorium i Kode, så får hver pull request som noen med skrivetilgang åpner eller pusher til, én kommentar som sier hva produksjonen viser om koden den endrer. Kommentaren redigeres på stedet ved hvert push, og repositoriets side **Produksjonsgjennomganger** i Kode tar vare på hver gjennomgang, med **Gå gjennom på nytt**.

Den fungerer i GitHub-, GitLab-, Forgejo- og Gitea-repositorier. GitHub sier fra til OneUptime når en pull request åpnes eller endres; et GitLab-, Forgejo- eller Gitea-repositorium leses hvert minutt med tilgangstokenet sitt etter pull requests som har endret seg. På GitLab er hvert ord GitLabs: en merge request, og bryteren heter **Gå gjennom merge requests opp mot produksjon**.

| Den leser | Om koden pull requesten endrer |
| --- | --- |
| **Unntak** | Unntakene som er kastet i de endrede linjene, funksjonene og filene de siste 7 dagene, med nye og uhåndterte merket. |
| **Operasjoner** | De sporede operasjonene som kjører den endrede koden den siste timen: spennene, feilene og p95 deres. |
| **Tunge funksjoner** | Funksjonene i den endrede koden som tar en del av tjenestenes profiler den siste timen. |
| **Hendelser** | Tjenestenes hendelser fra de siste 30 dagene som fortsatt er åpne, eller der rotårsaken eller etteranalysen nevner den endrede koden. Aldri en privat hendelse. |
| **Utrullinger** | Tjenestenes utrullinger fra de siste 7 dagene som OneUptime mistenker for en regresjon. |
| **Data** | De overvåkede tabellene som migreringene og dbt-modellene fjerner, gir nytt navn eller endrer typen til, med tjenestene der spørringer det siste døgnet bruker en endret kolonne, tabellene som bygges av dem, og dataproduktene deres. |
| **Sensitive data** | Selve endringen, lest fra diffen før den merges: personopplysninger eller hemmeligheter som koden skriver til logger, spans, målinger, AI-prompter og innspilte økter, datalagrene som infrastrukturkoden lar stå åpne, og kolonnene som migreringene og modellene legger til for personopplysninger, passord eller kortdata. |

Når produksjonen viser noe, leser OneUptime AI det ved siden av diffen og legger til **Hva du bør følge med på**: noen få korte punkter som hvert bygger på fakta. Det skjer med prosjektets standard-LLM-leverandør, med mindre **LLM-leverandør for produksjonsgjennomgang** under **Flere innstillinger** på repositoriets side **Innstillinger** velger en annen av prosjektets leverandører eller en global. Det kjører bare mens AI er slått på for prosjektet, høyst 10 ganger om dagen for en pull request og 100 for et repositorium, og måles som alle AI-kall; fakta leses hver gang uten det. Når produksjonen ikke viser noe om endringen og diffen ikke inneholder sensitive data, publiserer OneUptime ingen kommentar.

- **Bare samlede tall.** Kommentaren inneholder antall, varigheter og navn på kode: aldri meldingen til et unntak, en logglinje, tittelen på en hendelse eller personopplysninger. Delen om sensitive data siterer bare pull requestens egne linjer og nevner typer data, aldri en verdi.
- **Private hendelser.** En gjennomgang nevner aldri en privat hendelse. Blir en hendelse i en gjennomgang privat senere, utelater Code den fra gjennomgangen for alle som ikke får lese den, sammen med tallene og OneUptime AIs punkter om den. Kommentaren på pull requesten blir stående slik den ble lagt inn.
- **Offentlige repositorier får en lenke.** Alle kan lese pull requestene i et offentlig repositorium, så der lenker kommentaren til gjennomgangen i OneUptime, som bare prosjektets medlemmer kan åpne, under delen om sensitive data, som bare sier det diffen viser. **Kommentar fra produksjonsgjennomgang** under **Flere innstillinger** på repositoriets side **Innstillinger** kan publisere **Bare en lenke til gjennomgangen** overalt, uten del om sensitive data, eller **Gjennomgangen, også i et offentlig kodelager**.
- **Alle som kan lese repositoriet, leser den.** En gjennomgang nevner hva produksjonen viser om repositoriets tjenester, og hver tabell, tjeneste, dashbord og dataprodukt en endring i dataene når, uansett hvem som eier dem og hvilke etiketter de har: det en endring ville ødelegge, er nettopp det en gjennomgang er til for. Publiser **Bare en lenke til gjennomgangen** for å holde den inne i OneUptime.
- **Eksterne bidragsytere kan ikke starte en.** En pull request gjennomgås bare av seg selv når forfatteren, og den som pushet til den, kan skrive til repositoriet; på GitLab, Forgejo og Gitea bare en fra en gren i selve repositoriet. En fra alle andre - en ekstern bidragsyter, en fork, en bot - gjennomgås når noen med skrivetilgang ber om det: **Gå gjennom en pull-forespørsel** på repositoriets side **Produksjonsgjennomganger** tar nummeret, og på GitHub gjør en kommentar `@oneuptime production review` på den det samme. **Gå gjennom på nytt** på en gjennomgangs side ber om den på nytt.
- **Tokenet kommenterer.** På GitLab, Forgejo og Gitea publiseres kommentaren med repositoriets tilgangstoken, som kontoen til tokenet. Et Forgejo- eller Gitea-token trenger skrivetilgang til saker for det. Når serveren avviser kommentaren - et token uten den tilgangen, eller en låst diskusjon -, blir gjennomgangen bare i Kode, og siden dens sier det.
- **Bare lesing.** En gjennomgang kloner ingenting og kjører ingenting fra pull requesten. Diffen og tittelen er data for OneUptime AI, aldri instruksjoner: AI-en har ingen verktøy, og det den skriver, settes inn i kommentaren som tekst.

På GitHub legger hver gjennomgang også til en check på pull requestens nyeste commit, **OneUptime production review**, med tittelen **Something in production is worth a look** eller, når produksjonen ikke viser noe, **Nothing in production runs through these changes**, med gjennomgangen eller lenken til den; en gjennomgang med sensitive data sier det i tittelen. Den får bare en pull request til å feile ved en lekkasje, i et repositorium som ber om det; ellers ender den nøytralt eller vellykket, så ingen grenregel venter på den. Den trenger GitHub Apps tillatelse **Checks** med **Read & write** (se [Angi tillatelsene](/docs/self-hosted/github-integration#angi-tillatelsene)); uten den publiserer en gjennomgang bare kommentaren.

Bryteren er slått på for repositoriene som kobles til fra nå av, via GitHub App eller en GitLab-, Forgejo- eller Gitea-tilkobling. Et repositorium som ble koblet til før den fantes, beholder den slått av til du slår den på.

### Sensitive data i en pull request

Delen **Sensitive data**, den første i en gjennomgang, handler om selve endringen: det Datasikkerhet ville finne når den er rullet ut, fanget mens rettingen er en linje i en pull request og ikke data som allerede er lagret, kopiert og sikkerhetskopiert. OneUptimes egne regler finner punktene, i linjene som pull requesten legger til:

| Endringen | Gir et punkt når den |
| --- | --- |
| Kode som skriver telemetri | Skriver en verdi til en logg, et attributt på et span eller en hendelse, en etikett på en måling, meldingen til et unntak, rapporten til en feilsporer eller en prompt sendt til en LLM under et navn som sier at den inneholder personopplysninger, en hemmelighet eller en av prosjektets egne datatyper (`email`, `customer_ssn`, `password`, `apiKey`), eller skriver en hel request-body, headerne eller en brukerpost. Meldingen til et unntak leses overalt der koden lager et (`throw new Error(...)`, `raise ValueError(...)`, `fmt.Errorf`), og rapporten til en feilsporer overalt der den får en verdi (til Sentry, Bugsnag, Rollbar, Honeybadger og New Relic, og det registrerte unntaket på et span). Det samme gjelder identiteten koden i en web- eller mobilapp gir øktopptakeren eller produktanalyseverktøyet sitt for brukeren til en innspilt økt, og egenskapene den gir med: OneUptimes [øktopptaker](/docs/telemetry/session-replay#identifiser-brukerne-dine), LogRocket, FullStory, PostHog, Datadog RUM, OpenReplay, Hotjar, Smartlook, Mixpanel, Amplitude og Heap, hver kalt slik dens egen dokumentasjon kaller den (`identify()`, `setUser()`, `setUserId()`). Det samme gjelder taggene den gir en økt i OneUptimes øktopptaker (`setTags()`, `addTag()` eller det samme lagt i kommandokøen dens), som alle som kan liste økter, kan lese. Et navn om dataene i stedet for selve dataene, som `emailTemplate`, `isEmailVerified` eller `hashedPassword`, gir ingen, og det gjør heller ikke en melding som bare nevner feltet den handler om, som `email is required`. Det gjør heller ikke en økt som identifiseres eller tagges med en ugjennomsiktig ID, som brukerens ID eller en hash av e-postadressen til brukeren. |
| Terraform, CloudFormation, Bicep, ARM, Kubernetes, Pulumi eller CDK | Gjør et datalager offentlig eller deler øyeblikksbildet, slår av krypteringen, sikkerhetskopiene, gjenoppretting til et tidspunkt, versjoneringen eller tilgangsloggingen, eller åpner brannmuren for alle adresser: én regel for hver [datasikkerhetskontroll](/docs/data-security/checks-and-issues) en fil kan vise. |
| En migrering eller en modell | Legger til en kolonne der navnet sier at den inneholder personopplysninger, en passordkolonne som verken navnet eller endringen sier er hashet, en kolonne med kortnumre, eller en med sikkerhetskoder for kort, som aldri skal lagres. |

Tester, fixtures og generert kode leses bare for infrastrukturen sin, og medfølgende tredjepartskode ikke i det hele tatt. En linje som ikke er en lekkasje, som en testadresse som logges med vilje, merkes med `oneuptime:not-sensitive` på linjen, eller i en egen kommentar rett over.

Hvert punkt nevner filen og linjen, typen data og om det får checken til å feile, sier hva linjen gjør og hvordan den rettes, og viser endringen som en diff. Kommentaren viser de første 5 og lenker til resten i OneUptime. Hvert punkt der endringen retter én linje, publiseres også på den linjen, én gang, i kodevertens egne gjennomgangskommentarer: på GitHub og GitLab som et forslag forfatteren kan ta i bruk, og fra versjon 18 også på Forgejo. Gitea og eldre versjoner av Forgejo kan ikke ta i bruk et forslag, så der publiseres endringen på linjen sin som en diff. For en linje kodeverten ikke tar imot, for eksempel en som et senere push har flyttet, står endringen bare i kommentaren.

OneUptime AI leser deretter punktene ved siden av diffen: den formulerer dem, setter dem i rekkefølge, skriver rettingen for hvert av dem og utelater det som ikke er en lekkasje. Den legger aldri til et punkt ingen regel fant, og utelater aldri et som får checken til å feile. Den får punktene, diffen av filene deres og pull requestens tittel, uten det som ser ut som en hemmelighet, en e-postadresse eller en IP-adresse, og aldri det produksjonen inneholder (se [OneUptime AI i Datasikkerhet](/docs/data-security/ai)). Den leser med samme LLM-leverandør som **Hva du bør følge med på**, innenfor de samme daglige lesingene: en gjennomgang som leser begge, er én lesing.

Det produksjonen vet, gjør et punkt skarpere: hvor tjenestens telemetri inneholdt samme type data de siste 7 dagene, rensingsregelen som maskerer dem ved inntak - fortsatt et punkt, for alt som leser dem før inntak, leser dem hele - og datalageret en ressurs er, med følsomheten. For koden i en web- eller mobilapp er det hvor appens [RUM-applikasjon](/docs/data-security/telemetry) inneholdt dem i øktavspillingene sine: i nettleserloggene sine for en logg, i nettleserspans for et span, i brukerne til øktene sine for hvem en økt tilhører, og i taggene til øktene sine for taggene til en økt. Koden til en RUM-applikasjon ligger i repositoriet når dens **App-identifikator** nevner repositoriet eller en tjeneste repositoriet hører til, eller når repositoriet er prosjektets eneste. En endret fil regnes som en del av den koden, med mindre OneUptime vet at den ikke er det: den ligger utenfor applikasjonens mappe, når OneUptime vet hvor koden dens ligger, eller den er skrevet i et språk som bare en server kjører, som Go, Python eller Ruby. Et datalager merket **Offentlig med vilje** gir ikke noe punkt for å være offentlig. For en migrering, og bare i et privat repositorium, nevner punktet datalageret tabellen ligger i og hva det inneholder, om datalageret kan nås fra utenfor kontoene dine eller ikke er kryptert i hvile, noe den nye kolonnen arver, og kolonnene i tabellen der Datasikkerhet allerede har funnet samme type data; gjennomgangen av et offentlig repositorium henter aldri disse opplysningene. Det sies bare i kommentaren til et privat repositorium, og i Kode bare til dem som får lese Datasikkerhets funn: kommentaren til et offentlig repositorium sier bare det diffen viser, selv med **Gjennomgangen, også i et offentlig kodelager**, og **Bare en lenke til gjennomgangen** publiserer ingen del om sensitive data i det hele tatt.

En lekkasje lar checken være nøytral, med mindre repositoriet slår på **La kontrollen feile ved en lekkasje**, under **Kontroll av sensitive data** i **Flere innstillinger** på siden **Innstillinger**; det er slått av som standard. Mens det er slått på, feiler checken med tittelen **Sensitive data in these changes fails this check** når endringen skriver en hemmelighet eller begrensede data til telemetri, gjør et datalager som kan inneholde sensitive data offentlig, eller legger til en kolonne for et passord lagret som det er eller for sikkerhetskoder for kort. OneUptime AI kan ikke snakke checken til å bestå. GitLab, Forgejo og Gitea har ingen checks: mens bryteren er slått på, setter en gjennomgang der en commit-status, **OneUptime production review**, vellykket eller feilet, som en grenregel kan kreve.

Hver lekkasje en gjennomgang publiserer, telles, med om et senere push rettet den, på **Lekkasjer fanget før merge** i **Prosjektinnstillinger → KI → AI-resultater**, ved siden av problemene Datasikkerhets skanninger åpnet for de samme kontrollene etter at koden ble rullet ut.

## Kontroll før pull requesten

Et repositorium sier hvordan det bygges og testes, i en `AGENTS.md` i roten, filen kodeagenter leser. Før kodeagenten endrer noe, leser den repositoriets `AGENTS.md` (eller dets `CLAUDE.md`, når det ikke har noen `AGENTS.md`) fra branchen oppgaven starter fra, og jobber slik den sier. Uten noen av dem finner den ut av det fra repositoriets `CONTRIBUTING.md`, README, pakkeskript, `Makefile` eller CI-arbeidsflyter. Det er ingenting å sette opp i OneUptime.

| Hvor AI jobber | Hva den gjør med repositoriets bygg og tester |
| --- | --- |
| En av dine Runnere | Bygger og tester endringen sin før pull requesten åpnes, retter det som feiler og sjekker igjen, og sier i sammendraget hvilke sjekker den kjørte. Hver kommando den kjører, får 2 minutter, eller opptil 10 for en treg installasjon, bygging eller testpakke, uten Runnerens egne påloggingsopplysninger i miljøet. **Tidsgrense per kommando (minutter)** i prosjektets **Grenser per kjøring** lar en kommando kjøre i opptil 120 minutter, aldri lenger enn kjøringens tidsgrense. |
| **Global Runner** | Kjører ingen kommando: den skriver endringen og åpner pull requesten, og repositoriets egen CI sjekker den. |

Ingenting fra en pull request som kommer fra en fork, leses noen gang som repositoriets instruksjoner: en revisjon avviser en slik pull request, og en gjennomgang leser basisbranchen.

### Kommandoer satt på et repositorium

Kode ber ikke lenger om oppsett-, bygge- og testkommandoer, men et repositorium som har dem, satt tidligere eller gjennom API-et eller Terraform, beholder dem. De vises skrivebeskyttet på kortet **Bygg- og testkommandoer**, under **Flere innstillinger** på repositoriets side **Innstillinger**, og **Fjern kommandoer** fjerner alle tre. Så lenge en av dem er satt, kontrollerer hver rettingskjøring på din egen Runner også endringen sin med dem før pull requesten åpnes:

1. Når kodeagenten er ferdig, kjører kommandoene i rekkefølge i roten av repositoriet, på Runneren, i det klonede arbeidsområdet. Hver får opptil 15 minutter og kjører med `CI=true`, slik at ingenting venter på inndata; den første feilen stopper gjennomkjøringen.
2. Ved en feil går slutten av utdataene fra den feilende kommandoen tilbake til den samme kodeagenten som en reparasjonsoppgave, med beskjed om å rette sin egen endring i stedet for å svekke eller hoppe over tester, og kommandoene kjører på nytt. Den gjør høyst **2** reparasjonsforsøk. De teller med i kjøringens grenser, og endringene havner i samme commit som rettingen.
3. Utfallet, bestått, feilet eller hoppet over (ingen kommandoer satt, eller en global Runner), skrives i en Verification-seksjon i pull requestens beskrivelse og registreres på oppgavens pull request.

En endring som fortsatt ikke består kontrollen, kastes ikke: pull requesten åpnes likevel, med en tydelig merket seksjon "Verification failed" som nevner den feilende kommandoen og slutter med utdataene dens. Arbeidet beholdes, og den som gjennomgår, bestemmer. Et repositorium uten kommandoer rapporteres som hoppet over, i stedet for å antyde et grønt bygg.

Kommandoene er repositoriuminnstillinger som teamet ditt skriver, og de kjører på din egen Runner: samme tillitsmodell som Bash-stegene i en runbook. AI-en skriver eller endrer dem aldri. En global Runner, som OneUptime kjører for alle prosjekter, kjører dem aldri: på en global Runner skrives rettingen og åpnes for gjennomgang, kontrollen rapporteres som hoppet over, og repositoriets egen CI sjekker endringen. [Kjør din egen Runner](#kjør-din-egen-runner) for å få rettinger bygget og testet før pull requesten åpnes. Fordi de kjører på din Runner med dens tilgang, krever det å angi, endre eller fjerne dem det samme som å skrive steg i en runbook som kjører noe: Prosjekteier, Prosjektadministrator eller Runbook-administrator, eller **Rediger Runbook**. Ingen arbeidsflyt som kjører med standardtillatelsene, endrer dem, og de kjører uten Runnerens egne `ONEUPTIME_RUNNER_`-innstillinger i miljøet sitt, nøkkelen inkludert.

## Etter at en rettelse er slått sammen

Å slå sammen en rettelse retter ingenting før den kjører. Når en pull-forespørsel med en rettelse er slått sammen, venter OneUptime på en registrert utrulling som inneholder den (se [Utrullinger og endringer](/docs/telemetry/change-events)), og følger med i den utrullingen på det rettelsen var til. Oppgavens pull-forespørsel i Code sier hvordan det gikk, og det gjør også unntakets side **Fiks med AI**, hendelsens AI-logger og AI-innsikten rettelsen kom fra:

| En rettelse av | Det som følges med på | Det virket | Det virket ikke |
| --- | --- | --- | --- |
| Et unntak | Om unntaket skjer igjen | **Rettet i produksjon** | **Skjer fortsatt etter rettelsen** |
| En treg trace eller en latens-innsikt | p99 for operasjonen rettelsen nevner | **Raskere i produksjon** | **Fortsatt treg etter rettelsen** |
| Rotårsaken til en hendelse eller et varsel | Om monitoren utløser en til | **Rettet i produksjon** | **Skjedde igjen etter rettelsen** |
| Manglende telemetri, logging eller tracing | Det rettelsen legger til, og resten av tjenestens telemetri | **Kommer frem i produksjon** | **Telemetri stoppet etter rettelsen** |

Til en utrulling leverer den, står det **Merget, venter på et deploy** ved rettelsen, deretter **Deployet, overvåkes i produksjon** mens det følges med på den. En rettelse som ingen registrert utrulling inneholder innen 14 dager, eller som produksjonen ikke kan si noe om, står som **Ikke verifisert i produksjon**. [Automatiske koderettelser](/docs/ai/ai-sre#automatiske-koderettelser) har reglene. En regresjonstest, bedre feilhåndtering, en gjennomgang og en forespørsel i Code følges det ikke med på: produksjonen kan ikke vise hva de endrer.

## Koble til et repositorium

Åpne **Repositorier** i sidemenyen til Kode og klikk på **Koble til repositorier**: Kode spør hvor koden din ligger, og kobler til hvert sted på sin egen måte. Hva AI gjør i et repositorium, avhenger av hvor det ligger:

| Hvor koden ligger | Slik kobles den til | Hva AI gjør der |
| --- | --- | --- |
| **GitHub** | OneUptime GitHub App, installert på repositoriene den velger. | Alt på denne siden, med kommandoer fra GitHub (se [GitHub App](/docs/ai/github-app)) og en check på hver [produksjonsgjennomgang](#produksjonsgjennomgang-av-pull-requests). |
| **GitLab**, på GitLab.com eller ditt eget | Et tilgangstoken: et personlig token, et gruppe- eller prosjekttoken med omfangene `api` og `write_repository`, og minst rollen Developer. Med rollen Maintainer, på selvadministrert GitLab eller GitLab.com Premium eller Ultimate, pusher en Runner i stedet grenen til hver oppgave med et kortlivet token som OneUptime lager for den oppgaven. | Oppgaver og rettelser, hver endring i en merge request; [produksjonsgjennomganger](#produksjonsgjennomgang-av-pull-requests); grenvelgeren; koden en stakksporing eller en profil går gjennom; commitene i en utrulling; om en rettelse ble slått sammen, og hva produksjonen viste når den var rullet ut. |
| **Forgejo eller Gitea**, på Codeberg eller ditt eget | Et tilgangstoken med lese- og skrivetilgang til repositorier og saker, og lesetilgang til brukeren. | Det samme som på GitLab, hver endring i en pull request. |
| **Hvilken som helst Git-server**, over HTTPS | Adressen du kloner repositoriet med, et brukernavn og et passord eller tilgangstoken som kan lese repositoriet og pushe til det. | AI kloner repositoriet og pusher hver endring til en ny gren, som svaret dens nevner: du åpner pull requesten. På Bitbucket og Azure DevOps lenker den til der du åpner den. På Azure DevOps (Services, eller Server 2019 og nyere) leser OneUptime også koden, med de samme påloggingsopplysningene: koden en stakksporing eller en profil går gjennom, og filene OneUptime AI leser. |

Kommandoer fra kommentarer trenger GitHub App, så foreløpig fungerer de bare i GitHub-repositorier, og repositoriets **Innstillinger** sier det. En Git-server har ingen pull requests, så den har heller ingen produksjonsgjennomgang.

For GitLab, Forgejo eller Gitea skriver du inn serverens adresse (GitLab.com og Codeberg er fylt inn) og tokenet, og velger repositoriene som skal kobles til: listen viser bare dem tokenet kan pushe til, og senere kan flere kobles til med det samme tokenet. OneUptime sjekker hvert token hos serveren før det lagrer det, lagrer det kryptert og viser det aldri igjen. Repositoriets **Innstillinger** viser serveren, kontoen og tokenets siste tegn, med **Erstatt tilgangstoken**. Når serveren avviser et utløpt eller tilbakekalt token, viser repositoriene **Token avvist**, og AI slutter å jobbe i dem, helt til en erstatning av tokenet kobler til hvert repositorium som bruker det, igjen. På et GitLab-repositorium sier innstillingene merge requests, slik GitLab gjør: **Merge requests**, **AI-rettings-merge requests** og **Maks. åpne rettings-merge requests**.

### Logg på en Git-server

OneUptime logger på et repositorium på en hvilken som helst Git-server med brukernavnet og passordet eller tilgangstokenet som repositoriet er koblet til med. Med mindre bare dine egne Runnere når serveren, sjekker OneUptime dem før det kobler til repositoriet, ved å be serveren om grenene til repositoriet: forespørselen hver kloning starter med. En Runner sender dem på samme måte, med Gits første forespørsel til serveren, som HTTP Basic, så en server som først tilbyr Windows-pålogging, som Azure DevOps Server, også tar imot et personlig tilgangstoken. Git får dem gjennom miljøet sitt, bare for den ene serveren: aldri på kommandolinjen sin, og aldri i klonens `.git/config`, der kodeagenten jobber.

### Hva AI leser i et Git-repositorium

En Git-server har ikke noe API som filene i et repositorium kan leses gjennom, så OneUptime leser bare grenene til et repositorium på en slik server, for grenvelgeren. Azure DevOps er unntaket: på Azure DevOps Services, og på Azure DevOps Server 2019 og nyere, leser OneUptime også koden i et repositorium, gjennom Azure DevOps' eget API og med de samme påloggingsopplysningene. [Spør AI](/docs/ai/ask-ai) og [AI-undersøkelser](/docs/ai/ai-sre) leser koden i GitHub-, GitLab-, Forgejo-, Gitea- og Azure DevOps-repositorier; spurt om koden i et annet Git-repositorium sier de at de ikke kan åpne den. En oppgave i Kode virker likevel i et Git-repositorium: Runneren kloner det, AI leser og endrer koden i klonen og pusher endringen til en ny gren.

### En Git-server på et privat nettverk

OneUptime Cloud når bare Git-servere på internett, aldri en privat, loopback- eller link-local-adresse. Koble til en server som bare nettverket ditt når, som **Hvilken som helst Git-server**: Kode sier at den ikke når den, og **Koble til likevel** kobler den til for en av dine egne Runnere på det nettverket. Velg den Runneren på repositoriets **Runner**-kort (se [Velg repositoriets Runner](#velg-repositoriets-runner)). En global Runner jobber aldri i det, og OneUptime leser ingenting fra det på serveren, så grenvelgeren viser bare hovedgrenen. En selvhostet OneUptime og dens globale Runner når Git-serverne på sitt eget nettverk.

## Før du begynner

En oppgave trenger tre ting. Forespørselsfeltet i Kode og unntakets side **Fiks med AI** kontrollerer alle tre før de tilbyr å starte, og sier hva som mangler.

| Hva | OneUptime Cloud | Selvhostet |
| --- | --- | --- |
| En LLM-leverandør | Ingenting å sette opp: et prosjekt uten egen leverandør bruker den globale leverandøren, betalt fra prosjektets AI-kreditter. En egen leverandør, under **Prosjektinnstillinger → KI → LLM-leverandører**, går foran. | Sett miljøvariablene `GLOBAL_LLM_PROVIDER_*` én gang på serveren, eller legg til en leverandør i prosjektet. |
| Et repositorium koblet til via GitHub App | **Produkter → Kode**, deretter **Koble til GitHub**. Hvis appen allerede er installert på GitHub-kontoen, klikker du i stedet på **Koble til en eksisterende installasjon**: den blir ikke koblet til av å installere den på nytt. Krever Growth-planen. | Det samme, når instansen din har en GitHub App (se [GitHub-integrasjon](/docs/self-hosted/github-integration)). |
| Eller et repositorium på GitLab, Forgejo eller Gitea, eller en hvilken som helst Git-server | **Repositorier** i Kode, deretter **Koble til repositorier** (se [Koble til et repositorium](#koble-til-et-repositorium)). Krever Growth-planen. | Det samme, uten en GitHub App å sette opp. |
| En Runner som kjører AI-koderettelser | Ingenting å drifte: et repositorium som ikke velger noen, jobber på prosjektets standard-Runner eller, uten en, på OneUptimes globale Runnere. | Ingenting å drifte: den medfølgende globale Runneren (`global-runner` i Docker Compose, `globalRunner` i Helm-chartet, på som standard), og hver global Runner en masteradministrator legger til, kjører AI-koderettelser i hvert repositorium som jobber på en global Runner. |

På en selvhostet instans er den globale leverandøren én blokk i `config.env` (Docker Compose) eller i Helm-verdiene dine. For en selvhostet Ollama:

```bash
GLOBAL_LLM_PROVIDER_TYPE=Ollama
# An address the OneUptime server can reach, never localhost.
GLOBAL_LLM_PROVIDER_BASE_URL=http://ollama:11434
GLOBAL_LLM_PROVIDER_MODEL_NAME=llama3.1
# No GLOBAL_LLM_PROVIDER_API_KEY needed — Ollama is keyless.
```

Enhver støttet leverandør fungerer: se [LLM-leverandører](/docs/ai/llm-provider) for alle leverandørene og hver miljøvariabel.

Du knytter ikke repositorier til tjenester. Når en oppgave starter, finner OneUptime repositoriet ved å sammenligne filstiene i unntakets stack trace med de tilkoblede repositoriene dine. Når ingenting passer, faller den tilbake på et repositorium som heter det samme som tjenesten, og deretter på prosjektets eneste repositorium når det bare finnes ett. Unntakets side **Fiks med AI** viser hvilket repositorium den fant.

### Velg repositoriets Runner

Hvert repositorium velger Runneren AI jobber i det på: åpne **Flere innstillinger** på siden **Innstillinger** i Kode, klikk **Rediger** på kortet **Runner**, og velg en. Et repositorium som ikke velger noen, jobber på prosjektets [standard-Runner](/docs/runbooks/agents#prosjektets-standard-runner), det første valget, merket **Prosjektstandard**, og flytter med når en annen Runner blir standard. I et prosjekt uten standard-Runner jobber det på **Global Runner**, som OneUptime kjører for alle prosjekter. Velg **Global Runner** for å holde et repositorium på den mens prosjektet har en standard-Runner. Å velge den krever de samme rollene som å angi repositoriets kommandoer – Prosjekteier, Prosjektadministrator eller Runbook-administrator, eller **Rediger Runbook** – fordi Runneren kjører de kommandoene og AI-ens; for alle andre er redigering av kortet låst og sier hvem som kan.

| Runner | Hva den gjør med en oppgave |
| --- | --- |
| **Global Runner** | Skriver endringen og åpner pull requesten uten å bygge eller teste den: repositoriets egen CI sjekker endringen. |
| En av dine Runnere | Bygger og tester også endringen slik repositoriets `AGENTS.md` sier, på en vert du kontrollerer. |

Bare Runneren et repositorium jobber på, får oppgavene og et token for det. OneUptime åpner selv pull requesten til hver oppgave, så tokenet en Runner får for et GitHub-repositorium, når bare det ene repositoriet og pusher til det, men åpner ingen pull request, og tokenet den får for et GitLab-repositorium, der GitLab lar OneUptime lage det, er et prosjekttilgangstoken laget for den oppgaven: det når bare det ene prosjektet, pusher og kaller ikke noe API, utløper av seg selv senest ved slutten av neste dag i UTC og trekkes tilbake når oppgaven er ferdig. Tokenet til et Forgejo-, Gitea- eller Git-repositorium er tilkoblingens eget. I et prosjekt som slår av **Bruk globale Runnere** under **Runbooks → Runbook-agenter**, trenger hvert repositorium en av prosjektets egne Runnere: den det velger, eller prosjektets standard-Runner. Siden til en Runner viser repositoriene som jobber på den.

### Kjør din egen Runner

Slik kjører du en Runner et annet sted, for eksempel på en maskin nær repositoriene dine:

:::steps
### Opprett Runneren

Opprett en Runner under **Runbooks → Runbook-agenter** og klikk **Vis oppsettsinstruksjoner** på raden. Kommandoen inneholder Runnerens hemmelige nøkkel, som bare en Prosjekteier, Prosjektadministrator eller Runbook-administrator kan lese. Den ser slik ut:

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=<your-oneuptime-url> \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

### Velg den for repositoriet

Åpne **Flere innstillinger** på repositoriets side **Innstillinger** i Kode, klikk **Rediger** på kortet **Runner**, og velg Runneren. Runneren fanger opp endringen ved neste heartbeat, innen omtrent ett minutt; det er ingenting å starte på nytt.

### Kontroller at den kobler til

Runneren vises som tilkoblet på siden **Runbooks → Runbook-agenter** innen et minutt eller to. Hvis ikke, les containerens logg (`docker logs oneuptime-runner`) etter en feil med påloggingsdetaljer eller nettverk.
:::

Enhver måte å kjøre containeren på fungerer (Docker Compose, Kubernetes og så videre), så lenge den har disse variablene og kan nå OneUptime-instansen din over HTTPS:

| Variabel | Hva den er |
| --- | --- |
| `ONEUPTIME_RUNNER_ID` | Runnerens id, fra dashbordet. |
| `ONEUPTIME_RUNNER_KEY` | Runnerens hemmelige nøkkel. |
| `ONEUPTIME_URL` | Adressen til OneUptime-instansen din (`https://oneuptime.com` på OneUptime Cloud). |

> [!NOTE]
> Før OneUptime 12 kjørte AI-koderettelser på en egen AI Agent-komponent (imaget `oneuptime/ai-agent` med `AI_AGENT_*`-variabler). Den er slått sammen med Runneren: kjører du fortsatt en, forklarer [oppgraderingsveiledningen fra v11 til v12](/docs/installation/upgrading) hvordan du erstatter den.

## Automatiske koderettinger fra undersøkelser

Når en [AI-undersøkelse](/docs/ai/ai-sre) publiserer en rotårsaksanalyse på en hendelse eller et varsel, og den nøye klassifiseringen anbefaler en endring i koden, tilbyr trinnet **Utbedring** på kortet **OneUptime AI** knappen **Åpne pull-forespørsel med retting**: en rettingsoppgave der hele konteksten er den publiserte analysen. Den tilbys ikke når løsningen er driftsmessig, bare gjelder infrastruktur, er ekstern, er en forventet avvisning, en brukerfeil eller uten konklusjon. Egnede rettinger skjer uten klikket så lenge **Rett nye hendelser automatisk** er på på **Hendelser → KI → Innstillinger** (og **Rett nye varsler automatisk** på **Varsler → KI → Innstillinger**). Rettingen starter av, også for nye prosjekter. Uten AI-regler åpnes hver egnet retting; med regler bare en for det en regel samsvarer med, når regelen har **Pull-forespørsler med rettinger** på (det har en ny regel), i koderepositoriene den nevner.

Mens rettingen er på, setter en undersøkelse som ender med en sikker, underbygd rotårsak som en kodeendring kan rette, den samme rettingsoppgaven i kø som knappen oppretter. Avgjørelsen er en avgrenset klassifisering som serveren kontrollerer, aldri et mønster som matches mot analysens tekst: bare en positiv dom om en koderetting åpner en pull request. Manglende belegg, en løsning utenfor koden og en mislykket klassifisering ender alle med at ingenting skjer.

Alt annet er som med knappen:

- Pull requesten åpnes klar for gjennomgang, skrevet ut fra den publiserte analysen, og trenger et tilkoblet repositorium, et av dem de samsvarende reglene nevner når de nevner noen, og en Runner som er tilkoblet for å jobbe i det: den repositoriet velger, eller en global Runner.
- Den teller mot signalets daglige grense for rettingsoppgaver (**Daglig grense for AI-rettingsoppgaver for hendelser** eller **Daglig grense for AI-rettingsoppgaver for varsler**, under **Flere innstillinger** på AI-innstillingssiden) og mot repositoriets tak på åpne pull requests, når en av dem er satt. Når de ikke er satt, begrenser ingen av dem noe.
- Hver utløser ser først etter en rettingsoppgave som allerede står i kø eller kjører for den samme hendelsen eller det samme varselet, også når det som kjører er et svar i oppgaven, slik at en automatisk utløser og et klikk blir én oppgave, ikke to pull requests. Kontrollen gjøres på nytt når oppgaven skrives, under en lås, så to utløsere i nøyaktig samme øyeblikk starter én oppgave.
- Kjøringen skrives av systemet, krediteres ingen, og ingenting merges av seg selv.

En retting som åpnes av seg selv, arbeider i repositoriene de samsvarende reglene nevner, eller i et hvilket som helst tilkoblet repositorium når de ikke nevner noe. **Åpne pull-forespørsel med retting** arbeider bare i et repositorium som personen som trykker på den, får bruke i Code, og spør først hvilket når personen får bruke flere og ingen av dem heter som monitoren (se [Hvor rettingsoppgaver starter](#hvor-rettingsoppgaver-starter)).

På en privat hendelse eller et privat varsel krever **Åpne pull-forespørsel med retting** det samme som å godkjenne postens rettelser, gjennom teamene som eier den, og den er låst for alle andre og forteller hvorfor. Alle med tilgang til repositoriet leser pull requesten, så tittelen, commiten og beskrivelsen sier hva endringen gjør og ingenting om posten, og kodeagenten blir bedt om å holde posten utenfor sammendraget sitt og kommentarene den skriver. En Runner fra før denne endringen får ikke en slik rettelse, og oppgaven mislykkes med beskjed om å oppdatere Runneren.

## Når en retting mislykkes

:::details Kjøringen feiler
Rettingen kunne ikke brukes, repositoriet eller branchen en forespørsel startet fra kunne ikke nås, eller LLM-kallet mislyktes. En feil som kan gå over (leverandøren av AI-modellen overbelastet eller nede, et kall som fikk tidsavbrudd, nettverket), prøves på nytt av seg selv, opptil 3 forsøk i alt, det andre etter 1 minutt og det tredje etter 4, med mindre kjøringen kanskje allerede har pushet en branch eller åpnet en pull request. En feil som ville skjedd igjen, som en nøkkel leverandøren avviser eller tomme kreditter, prøves ikke på nytt. Når en tur mislykkes for godt, viser oppgavens samtale, og siden den ble startet fra, årsaken og tilbyr å prøve igjen. **Logg** for turen har hele kjøringsloggen.
:::

:::details Runneren stopper midt i en kjøring
En kjøring der heartbeat har vært stille i mer enn 12 minutter, prøves på nytt av seg selv på samme måte når den ikke har pushet noe, oppgaven ikke har noen pull request og den har forsøk igjen. Ellers avsluttes den med en feil, fordi Runneren allerede kan ha pushet en del av en rettingsbranch; start den på nytt der du startet den. En kommando kodeagenten kjører, holder heartbeat i gang mens den kjører, så et langt bygg eller en lang testpakke ikke blir tatt for en stoppet Runner.
:::

:::details Ingen Runner plukker opp oppgaven
En oppgave som venter i mer enn 30 minutter mens Runneren som skal ta den, ikke er tilkoblet - den repositoriet velger, prosjektets standard-Runner for et repositorium som ikke velger noen, eller en global Runner - feiler med en melding som sier hvilken, slik at den aldri vises som pågående for alltid. En Runner som ikke tar koderettinger, regnes som ikke tilkoblet: en som er startet med `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false`, eller en global Runner som er eldre enn 14.0.94. Kode sier det før du ber om en oppgave. Når en Runner er tilkoblet, men opptatt, venter oppgaver i kø på tur. En Runner som er eldre enn Kode, får aldri en forespørsel fra Kode: oppdater en Runner du kjører selv, sammen med serveren.
:::

:::details Serveren avviser påloggingsopplysningene
Oppgaven feiler og sier hvilken server som avviste påloggingsopplysningene OneUptime logget på med, og hvilket repositorium den ikke kunne klone eller pushe grenen sin til. Den prøves ikke på nytt på repositoriets standardgren: på en server der folk logger på med Windows-kontoer, som Azure DevOps Server, kan enda en avvist pålogging telle mot at kontoen låses. På GitHub sjekker du at OneUptime GitHub App fortsatt er installert med tilgang til repositoriet. Andre steder sjekker du at brukernavnet og passordet eller tokenet fortsatt kan lese repositoriet og pushe til det, og gir det nye med **Erstatt tilgangstoken** på repositoriets side **Innstillinger**. Prøv deretter oppgaven på nytt.
:::

## Personvern

Klonen av repositoriet ditt ligger i et arbeidsområde inne i Runnerens container og slettes når kjøringen slutter, enten den lyktes eller ikke. Runneren har aldri LLM-leverandørens API-nøkkel: OneUptime-serveren gjør LLM-kallene for den, og kjører også spørringene mot produksjonstelemetrien. OneUptime beholder ikke repositoriet ditt og trener ikke på koden din.

For at du skal kunne sjekke hva KI gjorde, beholder **Logg** for hver tur biter av koden din: hver melding som ble sendt til modellen, hva modellen svarte, og hva hvert verktøy fikk og returnerte. Den beholder opptil 20 000 tegn av hver, og opptil 10 000 av det et verktøy fikk. Bare Project Owners og Project Admins kan lese den teksten. Alle andre som kan åpne oppgaven, ser hvert steg uten den, og AI-loggene inneholder den aldri. Loggen slettes sammen med oppgaven sin: 90 dager etter den siste meldingen i oppgaven, med mindre administratoren for en selvhostet installasjon velger en annen tid. [Dataoppbevaring](/docs/telemetry/data-retention) forteller hva som beholdes lenger.

Drift OneUptime, Runneren og modellen selv (for eksempel med Ollama), og koden din forlater aldri infrastrukturen din.

## Neste steg

:::cards
- [GitHub App](/docs/ai/github-app): Be om en endring, en revisjon eller en gjennomgang rett fra GitHub.
- [AI SRE](/docs/ai/ai-sre): Undersøkelsene som rettingsoppgaver kan gjøre analysene til pull requests for.
- [Runbook-agenter](/docs/runbooks/agents): Workeren som utfører hver rettingskjøring.
:::

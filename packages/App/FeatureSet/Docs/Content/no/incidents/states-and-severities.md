# Hendelsestilstander og alvorlighetsgrader

Hver hendelse har to klassifiseringer: en **tilstand** som sier hvor den er i responsen din, og en **alvorlighetsgrad** som sier hvor mye det gjør vondt. Denne siden forklarer hva hver tilstand gjør, hvordan du legger til dine egne, og hvordan alvorlighetsgrader rangeres — for alle som setter opp hendelser, eller som vil vite hvorfor en hendelse tilkalte eller ikke, ble løst eller ikke, eller ble vist på en statusside eller ikke.

:::cards
- [Legg til dine egne tilstander](#legg-til-dine-egne-tilstander): Form responsen din, og se hva hver tilstand teller som.
- [Hva bekreftelse gjør](#hva-bekreftelse-gjør): Tilkallingen stopper, og SLA-en merkes som besvart.
- [Hva løsning gjør](#hva-løsning-gjør): Monitorene gis fra seg, og SLA-en lukkes.
- [Gi abonnentene beskjed](#gi-statussideabonnenter-beskjed-om-en-tilstandsendring): Portene en tilstandsendring passerer før en statusside får høre om den.
:::

## Slik fungerer det

I dashbordet ligner tilstander og alvorlighetsgrader på hverandre — begge vises som fargede merker i listen over hendelser og som en farget prikk foran navnet overalt der du velger en, og begge er lister i prosjektet som du kan gi nytt navn og ny farge. De gjør svært forskjellige jobber.

Tilstander styrer atferd. Tre boolske flagg på tilstandenes rader avgjør, sammen med tilstandenes rekkefølge, hvilke hendelser som teller som aktive, hvilke knapper som vises i hendelsens overskrift, når SLA-klokken stopper, og når hendelsen forsvinner fra statussiden din. Alvorlighetsgrader styrer ingenting i seg selv — de er etiketter som beskriver påvirkningen, og som andre regler kan samsvare med.

```mermaid title="Hendelser går bare nedover i listen; hvor en tilstand står, avgjør hva den teller som"
flowchart TB
    subgraph open["Teller som ikke bekreftet"]
        identified["Identified"]
    end
    subgraph working["Teller som bekreftet"]
        acknowledged["Bekreftet"]
        mitigated["Mitigated (egen)"]
    end
    subgraph done["Teller som løst"]
        resolved["Løst"]
        closed["Closed (egen)"]
    end
    identified --> acknowledged
    acknowledged --> mitigated
    mitigated --> resolved
    resolved --> closed
    identified -. "hopp over" .-> resolved
```

Modellen `IncidentState` har `name`, `description`, `color` og `order`, pluss tre booleans: `isCreatedState`, `isAcknowledgedState` og `isResolvedState`. Alt produktet gjør med tilstander, tar utgangspunkt i de booleans og i `order` — aldri i tilstandens navn. Derfor kan du gi **Løst** navnet "Closed" uten at noe går i stykker: flagget følger med raden.

Modellen `IncidentSeverity` har `name`, `description`, `color` og `order` og ingenting annet. Det finnes ingen flagg. Ingenting i OneUptime behandler av seg selv **Kritisk hendelse** annerledes enn **Mindre hendelse** — alvorlighetsgraden betyr bare noe der du peker noe på den, som treffkriteriet **Alvorlighetsgrader for hendelser** i en vaktregel.

Noen raske regler:

- **Velg alvorlighetsgrad for å formidle påvirkningen** — den vises i listen over hendelser og på hendelsens **Oversikt**, og den er et påkrevd felt når du erklærer en hendelse.
- **Velg tilstander for å forme prosessen din** — trinnene i responsen du faktisk går gjennom, i den rekkefølgen du går gjennom dem.
- **Ikke legg hastegrad inn i tilstander** — en tilstand med navnet "Critical" tilkaller ingen. Det gjør alvorlighetsgraden sammen med en vaktregel.

> [!TIP]
> Begge listene opprettes når prosjektet ditt opprettes, og begge redigeres under **Hendelser → Innstillinger**. Den seksjonen av sidemenyen til Hendelser er brettet sammen som standard, så brett ut **Innstillinger** før du leter etter dem.

## De forhåndsopprettede tilstandene

Tre tilstander opprettes med prosjektet, i denne rekkefølgen. Opprettelsen er idempotent — en tilstand legges bare til når det ikke allerede finnes en med det navnet.

| Tilstand         | `order` | Flagg                 | Farge     | Hva den betyr                                      |
| ---------------- | ------- | --------------------- | --------- | -------------------------------------------------- |
| **Identifisert**   | `1`     | `isCreatedState`      | `#fd625e` | Tilstanden nye hendelser havner i.                 |
| **Bekreftet**    | `2`     | `isAcknowledgedState` | `#ffbf53` | Noen har tatt hendelsen.                           |
| **Løst**         | `3`     | `isResolvedState`     | `#2ab57d` | Hendelsen er over og slutter å telle som aktiv.    |

> [!NOTE]
> Den første tilstanden heter **Identifisert**, selv om flere beskrivelser i produktet fortsatt kaller den "created"-tilstanden. Når et dokument eller et verktøytips sier "opprettelsestilstand", mener det tilstanden som har `isCreatedState` — i et nytt prosjekt er det **Identifisert**.

## Hva hvert tilstandsflagg faktisk gjør

| Flagg                 | Formål                                                                                                                                                                                               |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | Tilstanden en hendelse får når ingen har valgt en — med mindre prosjektet lar hendelser erklært for hånd starte som bekreftet, og en slik hendelse ikke tilkaller noen vaktpolicy: se [Hendelser erklært for hånd](#hendelser-erklært-for-hånd). Har ingen tilstand i prosjektet dette flagget, feiler opprettelsen av en hendelse med en feil som ber deg legge til en opprettelsestilstand for hendelser fra innstillingene. |
| `isAcknowledgedState` | Markerer prosjektets bekreftede tilstand: den **Bekreft** flytter en hendelse til, og som statistikkflisen for bekreftelse er oppkalt etter. En hendelse i den, i en senere tilstand, eller løst, er bekreftet — **Bekreft** tilbys ikke lenger for den, vakten slutter å tilkalle for den, og SLA-en merkes som besvart. |
| `isResolvedState`     | Markerer prosjektets løste tilstand: den **Løs** flytter en hendelse til, og som statistikkflisen for løsning viser. En hendelse i den, eller i en senere tilstand, er løst — den forsvinner fra **Aktive hendelser** og fra den aktive delen av en statusside, og SLA-en merkes som løst. |

Et prosjekt har én tilstand med hvert flagg. De tre tilstandene med flagg har merket **Innebygd** på innstillingssiden; hold musen over det (eller gå til det med Tab) for å lese hva OneUptime gjør med tilstanden. De kan få nytt navn, ny farge og dras, men:

- **De beholder rekkefølgen sin.** Opprettelsestilstanden kommer før den bekreftede, og den bekreftede før den løste. En dragning som ville bryte det — **Løst** over **Bekreftet** for eksempel — avvises, radene går tilbake, og siden sier hvorfor.
- **De kan ikke slettes.** **Slett** blir værende i radens meny, låst, med årsaken. En massesletting hopper over dem og nevner dem som ikke slettet. API-et nekter også å slette et prosjekts siste opprettelses-, bekreftede eller løste tilstand.
- **De beholder flagget sitt, og ingen annen tilstand får det.** En endring sendt gjennom API-et, Terraform eller en arbeidsflyt som ville fjerne flagget, eller også gi det til en annen tilstand, avvises med en begrunnelse: gi heller tilstanden med flagget nytt navn. I et prosjekt som fra før har to tilstander med samme flagg, gjelder den første i rekkefølgen. Begge kan fortsatt få nytt navn og ny farge og flyttes, og flagget kan fjernes fra den ene av dem.

Fordi grensesnittet leser tilstandsnavn dynamisk, endrer et nytt navn det du ser overalt — statistikkflisene (**Bekreftet etter** og **Løst etter** med de forhåndsopprettede navnene), bekreftelsen **Merk hendelse som …** for en egen tilstand og merket i listen over hendelser følger alle navnet du ga raden.

## Hendelser erklært for hånd

Hver ny hendelse starter i opprettelsestilstanden din og venter der på å bli bekreftet. Når du erklærer en selv, er det som regel du som tar deg av den: du blir Hendelsesleder for den idet du erklærer den, og å bekrefte den er bare ett klikk til. Et prosjekt kan i stedet la slike hendelser starte som bekreftet.

:::steps
1. Åpne **Hendelser → Innstillinger → Tilstander og alvorlighetsgrad → Hendelsesstatus** (`/dashboard/{projectId}/incidents/settings/state`).
2. Slå på **Start manuelt erklærte hendelser som bekreftet** under listen over tilstander. Den lagres så snart du slår den om.
:::

Den er slått av i alle prosjekter til du slår den på, så en oppgradering endrer aldri hvem som blir tilkalt. Bare Prosjekteiere og Prosjektadministratorer kan endre den; for alle andre er bryteren låst og sier hvilken tillatelse den krever.

Så lenge den er slått på, starter en hendelse som erklæres for hånd — med **Erklær hendelse**, uansett hvor du åpner den, eller med hendelsesskjemaet i Slack eller Microsoft Teams — i den bekreftede tilstanden din når begge disse vilkårene er oppfylt:

- **Ingen tilstand er valgt for den**, verken av deg eller av malen den erklæres fra. En valgt tilstand vinner, som alltid.
- **Den tilkaller ingen vaktpolicy**, verken en du har valgt, eller en fra malen dens. Velger du en policy, starter hendelsen i opprettelsestilstanden din, som før, slik at policyen tilkaller personene sine.

Når den starter som bekreftet, tilkaller den ingen: som for enhver hendelse som [erklæres allerede bekreftet](/docs/incidents/declaring-incidents#erklært-allerede-bekreftet-eller-løst), kjører ingen vaktpolicy, heller ikke en som en vaktregel legger til. SLA-en starter allerede som besvart, og tiden til bekreftelse er null, noe som teller med i MTTA-en din.

**Erklær hendelse** sier det før du erklærer: under **Innledende tilstand**, under **Vaktpolicy** så lenge ingen er valgt, og i sammendraget, som da alltid nevner **Innledende tilstand**. Det fyller aldri ut **Innledende tilstand** for deg: en tilstand som er valgt der, vinner, så vaktpolicyene du velger i det siste trinnet, ville ikke tilkalle noen. Slack og Microsoft Teams sier det under vaktpolicyene sine og i meldingen som bekrefter hendelsen.

Hendelser som ingen erklærer for hånd — åpnet av monitorer eller av hendelsesregler for varsler, via API-et, Terraform, arbeidsflyter eller skjemaer, fra en sikkerhetssak eller av OneUptime AI — starter i opprettelsestilstanden din, som før. Via API-et er bryteren prosjektets `startIncidentsDeclaredByHandAcknowledged`.

## Legg til dine egne tilstander

En tilstand du legger til, er et trinn i responsen din som de tre forhåndsopprettede ikke nevner: "Investigating", "Mitigated", "Monitoring", "Closed".

:::steps
### Åpne listen over tilstander

Gå til **Hendelser → Innstillinger → Tilstander og alvorlighetsgrad → Hendelsesstatus**. Kortet **Hendelsesstatuser** viser tilstandene dine i rekkefølge, én rad hver: et grep å dra den i, fargen og navnet, hva en hendelse i den **Teller som**, og beskrivelsen. Setningen under tittelen sier det rett ut: hendelser beveger seg bare nedover i denne listen.

### Opprett tilstanden

Klikk på **Opprett Hendelsesstatus** i kortets overskrift, og fyll ut skjemaet (feltene nedenfor). Den nye tilstanden legges til **rett over den løste tilstanden** — der de fleste tilstander hører hjemme, og aldri under den, der den stille ville telle som løst.

### Dra den på plass

Dra en rad i grepet for å flytte den. Den nye rekkefølgen lagres når du slipper; det er ikke noe rekkefølgenummer å skrive. Med tastaturet setter du fokus på grepet, trykker mellomromstasten, flytter med piltastene og trykker mellomromstasten igjen. Kolonnen **Teller som** oppdateres når du slipper raden.
:::

**Rediger** åpner det samme skjemaet som opprettelsen. Tilstandens ID står under **Vis ID** i radens meny.

| Felt            | Påkrevd | Hva det gjør                                                                                                                                                                                                                                                       |
| --------------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Navn**        | Ja      | Minst to tegn. Plassholderen foreslår noe som "Investigating".                                                                                                                                                                                                     |
| **Beskrivelse** | Nei     | Fri tekst som forklarer når en hendelse står i denne tilstanden.                                                                                                                                                                                                   |
| **Farge**       | Ja      | Allerede valgt når skjemaet åpner: en farge ingen av tilstandene i listen bruker ennå, slik at en ny tilstand aldri får samme røde farge som den over. Velg en annen fra raden med navngitte farger (Rød, Oransje, Limegrønn, Grønn, Blågrønn, Blå, Indigo, Lilla, Magenta, Rosa), eller bruk **Egendefinert farge** for en nøyaktig merkevarefarge som `#fd625e`. |
| **Bare for hendelser med disse etikettene** | Nei | Under **Flere felt**, for en tilstand du har lagt til. Med etiketter tilbys tilstanden bare på hendelser som har en av dem; tomt tilbys den på alle hendelser. Se [Begrens en tilstand til noen hendelser](#begrens-en-tilstand-til-noen-hendelser). |

Fargen farger tilstandens merke og prikken foran navnet i hver tilstandsvelger: erklærings- og malskjemaene, massehandlingen **Endre tilstand**, overskriftens tilstandsmeny og betingelsene i regler og filtre. Hver av de velgerne viser tilstandene i rekkefølgen denne siden setter dem i.

Du kan ikke sette de tre flaggene fra dette skjemaet — de hører til de forhåndsopprettede radene. En tilstand du legger til, er derfor en tilstand uten flagg, noe som har tre konsekvenser det er verdt å planlegge etter:

- **Hvor den står, avgjør hva den teller som.** Kolonnen **Teller som** viser det og endres mens du drar: over den bekreftede tilstanden er en hendelse i den **Ikke bekreftet**; fra den bekreftede tilstanden og nedover teller den som **Bekreftet**, så vaktpolicyene slutter å eskalere den; fra den løste tilstanden og nedover teller den som **Løst**, så statussider slutter å vise den som aktiv.
- **Over den løste tilstanden holder den hendelsen aktiv.** **Aktive hendelser** inneholder hendelsene der den gjeldende tilstanden står over den løste tilstanden, så en tilstand du legger til der, holder hendelsen i den aktive listen og i telleren i sidepanelet. En tilstand som er dratt under den løste tilstanden, teller som løst overalt — i de aktive listene, på statussider, i påminnelser og for SLA-en — og å flytte en hendelse inn i den fra **Løst** er ikke en ny løsning.
- **Du flytter en hendelse inn i den fra overskriften.** Når en hendelse er bekreftet, er hovedknappen i overskriften den neste tilstanden i rekkefølgen din, så en egen tilstand over den løste vises som **Merk som `<state name>`**, med **Løs** ved siden av. Pilen på hovedknappen viser hver annen tilstand etter den gjeldende, under **Endre tilstand til**. Bekreftelsen heter **Merk hendelse som `<state name>`**, med en sendeknapp **Merk som `<state name>`**.

> [!TIP]
> En vanlig form er et avbøtingstrinn mellom den bekreftede og den løste tilstanden — opprett "Mitigated", og den havner rett over **Løst**, etter **Bekreftet**, og teller som bekreftet. For et triagetrinn før noen har bekreftet hendelsen, drar du den over **Bekreftet**.

> [!NOTE]
> På OneUptime Cloud krever det planen **Growth** eller høyere å legge til eller endre hendelsestilstander og alvorlighetsgrader. Alle planer kan lese dem, bruke dem og slette dem du har lagt til.

## Begrens en tilstand til noen hendelser

Noen trinn hører til én type hendelse: "Tilsynet varslet" betyr noe for et datainnbrudd, og ingenting for en treg side. Gi en slik tilstand en etikett, så tilbys den bare på hendelser som har den etiketten.

:::steps
### Sett etikett på hendelsene

Den som erklærer hendelsen, kan velge etiketten, eller en regel legger den til: Under **Hendelser → Regler → Etikettregler** kan en regel treffe en hendelse på tittelen, alvorlighetsgraden, monitorene, etikettene deres eller deres **Monitortype**. Se [Etikett- og eierregler](/docs/configuration/label-and-owner-rules).

### Gi tilstanden etiketten

Gå til **Hendelser → Innstillinger → Tilstander og alvorlighetsgrad → Hendelsesstatus**, og rediger tilstanden. Velg under **Flere felt** etiketten i **Bare for hendelser med disse etikettene**; er det flere etiketter, trenger en hendelse bare én av dem. Listen viser nå kolonnen **Tilbys på** med etikettene til hver tilstand, eller **Alle hendelser** for en tilstand uten noen.
:::

En hendelse uten etiketten får ikke lenger tilstanden tilbudt: ikke av knappene og fremdriftslinjen på siden sin, ikke av **Endre tilstand** i listen, ikke på tidslinjen sin og ikke i Slack, Microsoft Teams, Mattermost eller mobilappen. En masseendring lar en slik hendelse være som den er, og sier hvorfor. Når du erklærer en hendelse, tilbyr **Innledende tilstand** tilstanden så snart du har valgt etiketten.

- **De innebygde tilstandene gjelder alle hendelser.** Å bekrefte og løse, for hånd eller automatisk, virker fra enhver tilstand.
- **En hendelse blir i tilstanden den er i**, også når den mister etiketten, og går videre derfra.
- **Filtre viser fortsatt alle tilstander**, så du kan finne hendelsene i hver av dem.
- **En episode går etter sine egne etiketter**, som en regel på fanen **Episoderegler** kan legge til. Hendelsene i den flyttes med den, uansett hvilke etiketter de har.
- **Sletter du etiketten**, forsvinner den også fra tilstanden. En tilstand som står igjen uten etiketter, tilbys på alle hendelser igjen.
- **Etikettene bestemmer hva som tilbys, ikke hva som er tillatt.** API-et, Terraform og arbeidsflyter kan flytte en hendelse til enhver senere tilstand. I API-et er etikettene tilstandens `onlyForLabels`.

## Rekkefølgen er en reell begrensning, ikke en visningspreferanse

Rekkefølgen håndheves når en tilstandsendring skrives, ikke bare når listen tegnes. Én regel gjelder for hver tilstandsendring av en hendelse, et varsel, en hendelses- eller varselepisode og en vedlikeholdshendelse, uansett hvem som gjør den — dashbordet, Slack, Microsoft Teams, API-et, Terraform, en arbeidsflyt eller OneUptime selv — og uansett om den sendes som en rad på postens tilstandstidslinje eller som en oppdatering av den gjeldende tilstanden:

- **Overganger bakover avvises.** Å flytte en hendelse til en tilstand som står tidligere i rekkefølgen enn den nåværende, feiler med en feil som nevner begge tilstandene: "Incident cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states." En episode er bundet av den samme regelen som hendelsene den grupperer, med sin egen feilmelding ("Episode cannot transition to …"), så en løst episode flyttes ikke tilbake til en tidligere tilstand — og heller ikke, gjennom den, hendelsene dens. En oppdatering som ville flyttet en post tilbake, avvises før noe lagres.
- **Å velge den gjeldende tilstanden på nytt avvises.** Å sette en hendelse i tilstanden den allerede er i, feiler med "Incident state cannot be same as previous state."
- **En tilbakedatert rad må passe mellom naboene.** Å sette inn en tidslinjerad avvises også når raden etter har den samme tilstanden, eller en som ligger tidligere i rekkefølgen. En tilstand som allerede var over da den ble lagt til, hører bare til historikken: eiere og statussideabonnenter får ikke beskjed om den, og feeden og kanalene sier at den ble lagt til i historikken, og fra når til når den gjaldt.
- **Knappene i overskriften følger plasseringen til de flaggede tilstandene i rekkefølgen.** **Bekreft** og **Løs** tilbys ut fra hvor den gjeldende tilstanden står i den sorterte listen. En egen tilstand som er plassert *etter* den løste tilstanden, viser aldri en knapp **Løs**, fordi en hendelse i den allerede teller som løst. Overskriftens tilstandsmeny og skjemaet for tilstandsendring i Slack og Microsoft Teams tilbyr bare tilstandene etter den gjeldende; for en post i listens siste tilstand sier Slack og Teams "There is no later state to move this incident to." i stedet for å åpne et tomt skjema.

Så når du legger til en tilstand, plasser den der en hendelse faktisk ville passert den. Å ordne den feil ser ikke bare rart ut — det gjør overganger umulige. Å flytte en tilstand lenger ned endrer hva hendelsene som allerede er i den, teller som, i det øyeblikket du slipper den.

En episode flytter bare hendelsene sine dit de kan gå. Når en episode endrer tilstand, flyttes hver av hendelsene dens bare med hvis hendelsens egen rekkefølge tillater endringen: En hendelse som allerede er i den tilstanden, eller forbi den — løst på egen hånd, eller i en egen tilstand etter den løste tilstanden — blir der den er. Hver hendelses flytting står i hendelsens egen tidslinje og feed. I Slack og Microsoft Teams sier episodens egen tilstandsendring hvor mange av hendelsene som ble flyttet med: én melding, ikke én per hendelse. En hendelse med sin egen kanal får også vite om flyttingen der, som når den flyttes alene. En kanal hendelsesreglene dine publiserer i, og som ikke hører om episoden, får vite om hendelsene den flyttet én gang, i én melding som nevner dem.

Én endring går opp i listen igjen: en grupperingsregels gjenåpning. En regel som er satt til å gjenåpne nylig løste episoder, gjenåpner en løst episode når en samsvarende hendelse kommer innenfor tidsvinduet dens, og flytter episoden tilbake til opprettelsestilstanden din. Det er OneUptimes egen endring — ingenting du sender, kan be om den — og den gjenåpner ikke episodens hendelser.

For å rette opp en tilstand som er satt ved en feil, sletter du raden dens på siden med postens tilstandstidslinje (se [Tilstandstidslinjen](#tilstandstidslinjen)). Posten går tilbake til tilstanden i den siste gjenværende raden; en episode der du sletter raden som løste den, er åpen igjen, og løsningstidspunktet dens tømmes. Er posten da ikke lenger bekreftet, fortsetter tilkallingen der den stoppet: hver vaktpolicy tilkaller sitt neste nivå, og personer der reglene fortsatt har noe å sende, får det.

Via API-et og Terraform er rekkefølgen kolonnen `order`: lavere tall kommer først. En tilstand som opprettes uten, havner rett over den løste tilstanden. Et tall du skriver, beholdes slik det er skrevet, og flytter ingen annen tilstand, så en tilstand som styres av Terraform, leser tilbake tallet den fikk; av to tilstander med samme tall vises den eldste først. De innebygde tilstandene beholder likevel rekkefølgen sin: en skriving som ville gi to av dem samme tall eller bringe dem ut av rekkefølge, avvises.

## De forhåndsopprettede alvorlighetsgradene

Tre alvorlighetsgrader opprettes med prosjektet, i denne rekkefølgen, den mest alvorlige først:

| Alvorlighetsgrad      | `order` | Farge     | Forhåndsopprettet beskrivelse                                                                                                                                                             |
| --------------------- | ------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Kritisk hendelse** | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.                                                          |
| **Større hendelse**    | `2`     | `#fd625e` | Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing. |
| **Mindre hendelse**    | `3`     | `#ffbf53` | Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance. |

Alvorlighetsgraden er påkrevd når du erklærer en hendelse, og den er påkrevd i hver hendelsesspesifikasjon i kriteriene til en monitor, så hver hendelse — manuell eller automatisk — kommer med en. Se [Opprette en hendelse](/docs/incidents/declaring-incidents) for erklæringsflyten og [Hendelse- og varslingsmaler](/docs/monitor/incident-alert-templating) for veien via monitorer.

## Rediger alvorlighetsgrader

Gå til **Hendelser → Innstillinger → Tilstander og alvorlighetsgrad → Hendelsesalvor**. Samme form som tilstandssiden — én rad per alvorlighetsgrad, den mest alvorlige først, dra en rad for å endre rangen, **Opprett Hendelsesalvor** legger til en på slutten (den minst alvorlige), med **Navn**, **Beskrivelse** og **Farge** på skjemaet, fargen allerede valgt som på tilstandsskjemaet.

Rangen betyr noe overalt der OneUptime sammenligner alvorlighetsgrader: en episode tar alvorlighetsgraden til den mest alvorlige hendelsen sin, og Critical og Warning i en anbefaling for en monitor tilsvarer den første og andre alvorlighetsgraden din.

To forskjeller fra tilstander:

- **Ingen er innebygd.** Enhver alvorlighetsgrad kan slettes, også de tre forhåndsopprettede, når ingen hendelse og ingen episode har den lenger: se [Arkivere en status eller alvorlighetsgrad](#arkivere-en-status-eller-alvorlighetsgrad).
- **Det finnes ingen flagg å arve og ingen "Teller som".** En ny alvorlighetsgrad oppfører seg nøyaktig som de forhåndsopprettede — den er en etikett med en farge og en rang.

Der alvorlighetsgraden gjør mer enn å beskrive: under **Hendelser → Regler → Vaktregler** er feltet **Alvorlighetsgrader for hendelser** i en regel et treffkriterium. Å oppgi **Kritisk hendelse** der er hvordan "tilkall databaseteamet ved alt kritisk" uttrykkes — vaktpolicyen sitter på regelen, ikke på alvorlighetsgraden.

**Å endre alvorlighetsgraden til en hendelse** — under **Rediger** på hendelsens kort **Hendelsesdetaljer**, via API-et eller Terraform (`incidentSeverityId`), med en arbeidsflyt eller med KI-verktøyene — gjør de samme fire tingene uansett hvordan det sendes: hendelsens feed får en oppføring **Incident updated** som nevner den nye alvorlighetsgraden, hendelsens SLA-frister og SLA-status regnes ut på nytt, påminnelsesregelen samsvares på nytt, og hendelsesmålingene teller én endring av alvorlighetsgrad. Å lagre alvorlighetsgraden hendelsen allerede har, gjør ingen av dem, så redigerer du bare tittelen på en hendelse, blir SLA-fristene, påminnelsene og antallet endringer av alvorlighetsgrad som de var. Alvorlighetsgraden til et varsel fungerer på samme måte for feedoppføringen og påminnelsene.

## Arkivere en status eller alvorlighetsgrad

Arkiver en status eller alvorlighetsgrad som teamet ditt ikke lenger skal bruke, i stedet for å slette den. Arkivering endrer ingen hendelse. Sletting av en status fjerner radene dens fra hver hendelses historikk, og en alvorlighetsgrad kan ikke slettes så lenge hendelser har den.

- **Arkiver** ligger i radens meny **⋯**. Den spør først og viser reglene, malene, målingene, monitorkriteriene og arbeidsflytene som er satt opp til å bruke verdien: De fortsetter å bruke den til du endrer dem.
- **Personenes egne vaktregler blir værende.** For en alvorlighetsgrad sier dialogen også hvor mange personer som har vaktregler for den. De reglene forblir som de er, så hendelser med den varsler fortsatt de personene. På hver persons side **Slik når man meg** kommer den arkiverte alvorlighetsgraden sist, merket **Arkivert**: Reglene kan endres eller fjernes, men det kan ikke legges til nye.
- **Ingen kan velge den igjen.** Meldeskjemaet, **Endre tilstand**, hendelsens topptekst, Slack, Microsoft Teams, regler, maler og monitorkriterier utelater den. API-et, Terraform og MCP avviser den og nevner verdien og hvor den kan fjernes fra arkivet.
- **Hendelser beholder den.** En hendelse som har den, beholder den ved hver senere redigering, statustidslinjen viser den fortsatt, og du kan fortsatt filtrere på den.
- **Arkiverte verdier vises for seg**, i den sammenslåtte delen **Arkiverte hendelsesstatuser** eller **Arkiverte alvorlighetsgrader for hendelser** under tabellen, med hvem som arkiverte hver enkelt og når. **Fjern fra arkivet** setter en tilbake slik den var.
- **Noen kan ikke arkiveres.** Den opprettede, den bekreftede og den løste statusen, og prosjektets siste alvorlighetsgrad som ikke er arkivert. Deres **Arkiver** er låst, med begrunnelsen.

**Slett** forteller først hva den ville gjøre. Så lenge hendelser eller episoder har verdien, avvises slettingen, og dialogen viser dem. Ellers viser den hva slettingen ville endre, og tilbyr **Arkiver i stedet**. For å slette flere samtidig velger du dem og velger **Slett** under **Massehandlinger**: Dialogen sier først det samme for alle, de som ikke kan slettes, forblir som de er, og resten slettes.

## Flytt en hendelse gjennom tilstandene

Det er fem måter en hendelse skifter tilstand på:

| Måte                | Hvor                                                                                        | Hva den spør om                                                                                                                                                                                              |
| ------------------- | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Knapper i overskriften** | Hendelsens overskrift: **Bekreft**, **Merk som `<state name>`** og **Løs**, og **Endre tilstand til** under pilen på hovedknappen | En kort bekreftelse — **Bekreft hendelse** eller **Løs hendelse** — med **Varsle statussideabonnenter** og, brettet sammen under **Legg til et offentlig notat**, det valgfrie **Offentlig notat** med velgeren **Velg notatmal** (når prosjektet har notatmaler). En løsning folder også sammen en valgfri rotårsak under **Legg til rotårsaken**. |
| **Tilstandstidslinje** | **Tilstandstidslinje** i hendelsens sidemeny                                             | En rad som legges til for hånd, med **Hendelsesstatus**, **Begynner den** og **Varsle statussideabonnenter**.                                                                                               |
| **Rad i listen** | Menyen **⋯** på en hendelses rad i listen over hendelser: **Bekreft**, **Løs** og **Endre tilstand** | Bekreftelsen fra toppen, som nevner hendelsen. En hendelse som en annen endring har flyttet i mellomtiden, blir latt være, og dialogen sier hvorfor. Den spør ikke om rotårsaken. |
| **Masseendring**    | **Bekreft**, **Løs** eller **Endre tilstand** på et utvalg i listen over hendelser                                     | Én side med tilstanden, **Varsle statussideabonnenter** og det samme sammenbrettede **Legg til et offentlig notat**.                                                                                        |
| **Automatisk**      | Et monitorkriterium eller din egen kode                                                     | Et kriterium med **Løs hendelse automatisk** slått på løser hendelsen når kriteriet ikke lenger er oppfylt. API-et endrer tilstanden ved å opprette en rad på `/api/incident-state-timeline`.               |

Står den gjeldende tilstanden før den bekreftede tilstanden, tilbyr overskriften **Bekreft** og **Løs**. Etter den er hovedknappen den neste tilstanden i rekkefølgen din, med **Løs** ved siden av, eller **Løs** alene når ingen annen tilstand kommer først. Bekreftelse stopper også enhver eskalering fra vakten for hendelsen. Den som ikke kan endre hendelsens tilstand med rollen sin, ser knappene låst og ingen meny med andre tilstander: peker du på en, nevner den tillatelsene som ville gitt lov.

Hver av dem skriver en tidslinjerad. En tilstandsendring gjør også noen ting du ikke trenger å be om: den skriver en oppføring i hendelsens feed, tildeler en Hendelsesleder hvis hendelsen ikke har en ennå, og oppdaterer SLA-klokken. Å gjenåpne en løst hendelse starter en ny SLA-post fra tidspunktet for gjenåpningen.

## Hva bekreftelse gjør

En hendelse er bekreftet fra det øyeblikket den går inn i den bekreftede tilstanden din, i en senere tilstand — en tilstand **Mitigated** eller **Investigating** du har plassert under **Bekreftet** — eller i en løst tilstand, uansett hvilken av de fem måtene ovenfor som flytter den. Kolonnen **Teller som** på innstillingssiden for tilstander viser hvilke tilstander det er. Når den er bekreftet:

- **Bekreft tilbys ikke lenger.** Ikke i hendelsens overskrift, ikke i mobilappen (knappen og sveipet), ikke i Slack eller Microsoft Teams og ikke via `acknowledge_incident` på OneUptime MCP-serveren. Å bekrefte den likevel — fra en tilkallingsside, Slack eller Teams — flytter den ikke opp i listen igjen: svaret sier hvem som kom først, og når, for eksempel "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **Vakten slutter å tilkalle for den.** En vakthavende som bekrefter tilkallingen sin etter at en kollega har bekreftet hendelsen eller flyttet den videre, får tilkallingen sin bekreftet, og hendelsen blir værende der den er.
- **SLA-en merkes som besvart** ved den første slike flyttingen; å gå videre gjennom senere tilstander beholder det tidspunktet.
- **Tiden til bekreftelse løper til den første flyttingen** — statistikkflisen på hendelsens **Oversikt**, målingen **Time to Acknowledge**, en måling som slutter når **Hendelsen blir bekreftet**, og MTTA i sammendragene i Slack og Microsoft Teams. En hendelse som gikk rett fra **Identifisert** til **Investigating**, ble bekreftet da; en som ble løst med en gang, ble bekreftet da den ble løst.
- **Et filter Bekreftet** — på widgeten med en hendelsesliste på et dashbord for eksempel — viser hendelsene i den bekreftede tilstanden din og i enhver senere tilstand, opp til løst.
- **Hendelseslisten sier hvem som bekreftet den**, i kolonnen **Bekreftet av** eller, der listen ikke har plass til den, under hendelsens tilstand: den som gjorde den første flyttingen, fra dashbordet, mobilappen, en tilkalling, Slack eller Microsoft Teams. En API-nøkkel, en arbeidsflyt eller OneUptime selv nevnes som nettopp det. En hendelse som ble løst før noen bekreftet den, nevner personen som løste den, eller ingen når det ikke var en person, og en som er åpen igjen, nevner ingen. Filteret **Bekreftet av** over listen finner hendelsene én person har bekreftet.

Varsler og episoder følger samme regel, med varseltilstandene dine.

## Hva løsning gjør

En hendelse er løst når den går fra en tilstand over den løste tilstanden din inn i den løste tilstanden, eller inn i en senere tilstand — uansett hvilken av de fem måtene ovenfor som flytter den. Hver løsning:

- **Gir fra seg monitorene hendelsen holder.** En hendelse som erklæres åpen, holder monitorene sine: den satte dem i statusen fra **Endre monitorstatus til**, når den nevner en, og satte, når den ble erklært for hånd med **Sett overvåkingen på pause** avkrysset, overvåkingen deres på pause, unntatt på monitorer som er satt til å fortsette overvåkingen under hendelser. En redigering mens den er åpen — å legge til monitorer eller endre den statusen — får den også til å holde dem. Løsningen gjenopptar overvåkingen og setter dem tilbake til operativ, med mindre en annen åpen hendelse fortsatt ligger på dem, og fra da av holder hendelsen ingenting. En monitor som en annen åpen hendelse erklært for hånd fortsatt holder på pause, forblir på pause; en hendelse som er gjenåpnet siden løsningen, holder ingenting, så den holder ingenting på pause. Så en hendelse som erklæres allerede løst, gir ingenting fra seg, og det gjør heller ikke en ny løsning etter en gjenåpning: en status monitorene fikk i mellomtiden — fra sondene, fra vedlikehold eller satt for hånd — blir stående. Se [Overvåking mens en hendelse er åpen](/docs/incidents/declaring-incidents#overvåking-mens-en-hendelse-er-åpen).
- **Merker SLA-en som løst** og skriver, når OneUptime AIs utkast til etteranalyser er slått på, et utkast til en etteranalyse.

Å gå videre fra **Løst** til en senere tilstand — **Closed** for eksempel — er ikke en ny løsning: ingenting av dette kjører igjen, og ingen ny SLA starter. En hendelse som ble erklært før OneUptime begynte å registrere dette, gir fra seg monitorene ved neste løsning, som før.

## Skriv rotårsaken når du løser

Når overskriften til hendelsen løser den, med **Løs** eller med **Endre tilstand til** en løst tilstand, folder bekreftelsen sammen en valgfri **Rotårsak** under **Legg til rotårsaken**: hvorfor den skjedde. Det du skriver der, blir hendelsens rotårsak, som om du hadde skrevet det på siden **Rotårsak**, og undersøkelsen til OneUptime AI av hendelsen måles mot det (se [Hvor godt OneUptime AI gjør det](/docs/ai/ai-sre#hvor-godt-oneuptime-ai-gjør-det)). Lar du det stå tomt, løses hendelsen som før og beholder rotårsaken den har.

Å skrive den krever tillatelse til å redigere hendelsen, i tillegg til tillatelsen til å endre tilstanden: den som ikke har den, får ikke tilbud om **Legg til rotårsaken**, og en tilstandsendring vedkommende sender med en rotårsak, avvises helt, så hendelsen beholder tilstanden. Via API-et sender du den med raden du oppretter på `/api/incident-state-timeline`, som `writtenRootCause` i `miscDataProps`.

## Tilstandstidslinjen

Hendelsens side **Tilstandstidslinje** i hendelsens sidemeny er revisjonssporet for hver tilstand hendelsen har vært i. Kortet på den siden tegner hele hendelsens forløp som en tidslinje:

- **Båndet** viser hver tilstand som et stykke i sin farge, så langt som hendelsen var i den, slik at forløpet kan leses med ett blikk. Så lenge hendelsen er åpen, går båndet frem til **Nå**; når den er løst, slutter båndet like etter den siste endringen. Pek på et stykke for å se når det begynte og hvor lenge det varte, og klikk på det for å finne endringen i listen. Endringer som ligger for tett til å skilles, tegnes som ett stripete stykke: klikk på det, eller dra over båndet, for å zoome inn, og **Tilbakestill zoom** går tilbake.
- **Over båndet** står hver tilstand med tiden hendelsen var i den.
- **Under båndet** står hver endring, nyeste først, gruppert etter dag og i din tidssone: når den begynte og sluttet, hvor lenge den varte, hvem som gjorde den og under den **Abonnenter på statussiden:** om statussidevarslingen for endringen ble sendt, hoppet over eller fortsatt venter, med en lenke **flere detaljer** og — når sendingen mislyktes — en handling **Prøv på nytt**. **Prøv på nytt** sender bare tilstandsendringen til abonnentene som ikke har fått den ennå, med mindre du ber om at alle abonnentene får den på nytt.

Hver endring har to handlinger:

- **Vis årsak** — åpner en dialog **Rotårsak** som viser Markdown-en som ble registrert med tilstandsendringen.
- **Vis logger** — åpner en dialog som forklarer hvorfor statusen endret seg, med en visning **Hendelsestilstandslogg**. Når endringen er mer enn 90 dager gammel, viser visningen bare sammendraget av sjekken bak den, med mindre en selvhostet server beholder sjekker i sin helhet lenger: se [Dataoppbevaring](/docs/telemetry/data-retention).

**Tidslinje** og **Tabell** i kortets overskrift bytter mellom tidslinjen og tabellen siden var før: en rad per endring med **Begynner den**, **Slutter den** og **Varighet**, filtre, lagrede visninger og massehandlinger. Valget ditt lagres i nettleseren, for alle statustidslinjer. Varsler, episoder og vedlikeholdshendelser tegner sine tilstandstidslinjer på samme måte. En monitors og en nettverkslokasjons **Statustidslinje** åpner i stedet på den siste måneden, valgt som et hvilket som helst annet tidsintervall, med perioden før og etter ett klikk unna.

I dashbordet kan tidslinjerader legges til og slettes, men ikke redigeres; en hendelse beholder alltid minst én rad. Via API-et kan `startsAt` for en rad rettes, og hver måling som regnes ut fra tidslinjen, følger med. Raden før slutter da på det nye tidspunktet, som må ligge mellom begynnelsen av raden før og raden etter. Tilstanden til en rad kan også rettes, til en som passer mellom tilstandene til raden før og raden etter. Den siste raden beholder tilstanden sin, fordi hendelsen er i den: slett den raden i stedet.

> [!WARNING]
> Å slette feil rad omskriver hendelsens historikk, så bruk det som et verktøy for rettelser og ikke som en vane for opprydding.

## Listen Aktive hendelser

**Hendelser → Aktive hendelser** er listen du følger med på under en vakt. Definisjonen er nøyaktig én betingelse: hendelsens gjeldende tilstand står over den løste tilstanden din — den første tilstanden i rekkefølgen med flagget `isResolvedState`. Ingenting annet tas med i betraktningen — ikke alvorlighetsgraden, ikke alderen, ikke om noen har bekreftet den.

Punktet i sidemenyen har et rødt merke med en teller som bruker den samme spørringen, så merket og listen er alltid enige. Er det ingenting å se, sier siden det.

Den praktiske konsekvensen: en egen tilstand du legger til over den løste tilstanden, holder hendelser i denne listen — "Mitigated" er ikke "ferdig" — og en du plasserer etter den, tar dem ut, slik den løste tilstanden gjør. Varsler og episoder følger samme regel med egne tilstander, og tellerne i sidemenyen, påminnelsene, statussidene og mobilappen leser den alle.

**Alle prosjekter**, øverst i denne listen når du hører til mer enn ett prosjekt, åpner den for alle prosjektene du hører til, på én gang, med hver hendelses prosjekt ved siden av. Varslingsbjellen og **Aktive hendelser** i kommandopaletten åpner den også. Hvert prosjekts hendelser følger prosjektets egne tilstander, hver hendelse åpnes i sitt eget prosjekt, og du ser det du kunne sett i det prosjektet: ingenting fra et prosjekt der rollen din ikke kan lese hendelser, eller som krever enkel pålogging til du logger på med den, og en privat hendelse bare hvis den eies av deg eller et av teamene dine. **Ikke bekreftet** begrenser listen til hendelsene som fortsatt er i opprettelsestilstanden til prosjektet sitt. **Venter på deg** og **Venter på andre** deler dem etter hvem som skal ta seg av dem, slik varslingsbjellen gjør: se [Hva varslingsbjellen teller](/docs/introduction/home#hva-varslingsbjellen-teller).

## Gi statussideabonnenter beskjed om en tilstandsendring

En tilstandsendring kan gi abonnentene på statussiden din beskjed, men den går gjennom flere porter. Å forstå dem sparer mye feilsøking av typen "hvorfor fikk ingen beskjed".

```mermaid title="Når en tilstandsendring frem til abonnentene?"
flowchart TB
    change["Tilstandsendring<br/>lagret"] --> box{"Varselboksen<br/>slått på?"}
    box -->|Nei| skipped["Hoppet over"]
    box -->|Ja| note{"Offentlig<br/>notat med?"}
    note -->|Ja| carried["Notatet er<br/>meldingen"]
    note -->|Nei| queued["Rad satt i kø"]
    queued --> gates{"Gjennom alle<br/>portene?"}
    gates -->|Nei| reason["Hoppet<br/>over, årsak<br/>registrert"]
    gates -->|Ja| sent["Abonnentene<br/>har fått<br/>beskjed"]
```

Varsling bestilles per tidslinjerad med **Varsle statussideabonnenter** (`shouldStatusPageSubscribersBeNotified`), avkrysningsboksen i dialogen for tilstandsendringer og på det manuelle tidslinjeskjemaet. I dialogen for tilstandsendringer starter den slått av når hendelsen ble erklært uten å gi abonnentene beskjed. Den samme avkrysningsboksen avgjør også om dialogens offentlige notat gir noen beskjed. Når den er slått av, lagres raden med status hoppet over og en forklaring. Når den er slått på, settes raden i kø, og en bakgrunnsjobb plukker den opp — jobben kjører hvert minutt, så leveringen er rask, men ikke umiddelbar.

**Raden i køen hoppes deretter over når noe av dette gjelder:**

- **Den nye tilstanden er opprettelsestilstanden.** Abonnentene fikk allerede beskjed da hendelsen ble erklært, så den første tidslinjeraden sender bevisst ikke en ny melding.
- **Tilstanden var allerede over da den ble lagt til.** En tilbakedatert rad med en senere etter seg retter bare historikken: hendelsen er i en annen tilstand.
- **Hendelsen har ingen monitorer knyttet til seg.** Uten ressurser finnes det ingen statusside å koble hendelsen til.
- **Hendelsen er ikke synlig på statussiden** (`isVisibleOnStatusPage` er slått av).
- **Statussiden har slått av hendelser** (`showIncidentsOnStatusPage` er slått av). Dette gjelder per statusside — andre sider som viser den samme monitoren, får fortsatt beskjed.
- **Statussiden ligger utenfor hendelsens omfang.** En hendelse som med **Begrens til disse statussidene** er begrenset til noen statussider, gir bare de sidene beskjed blant dem som viser monitorene, og en side med **Vis bare hendelser som er begrenset til denne siden** slått på får aldri beskjed om en hendelse som ikke er begrenset til den. Også dette gjelder per statusside. Se [Én statusside per målgruppe](/docs/status-pages/one-status-page-per-audience).

**Én ting til som endrer utfallet.** Skriver du et **Offentlig notat** i dialogen for tilstandsendringer (under **Legg til et offentlig notat**) eller i massehandlingen **Endre tilstand** mens **Varsle statussideabonnenter** er slått på, merkes tidslinjeraden som allerede varslet i stedet for å bli satt i kø, og statusmeldingen sier at notatet bar den. Det er selve notatet som når abonnentene, så de får én melding i stedet for to. Et notat med bare mellomrom publiseres ikke, og raden settes i kø som vanlig. Tilstandsendringer for planlagt vedlikehold fungerer på samme måte. Hendelsestypen bak den vanlige meldingen om en tilstandsendring er `Subscriber Incident State Changed`.

**Notatet sier hva hendelsen er nå.** Fordi notatet er den ene meldingen, nevner det den nye tilstanden på hver kanal, slik meldingen om tilstandsendringen ville gjort: e-postens emne lyder `[Resolved Incident] <title>`, og detaljene viser en rad **Status** i tilstandens farge, SMS-en sier `Incident <title> on <status page> is Resolved.`, meldinger i Slack og Microsoft Teams har en linje `**Status:** Resolved`, og webhookens payload `IncidentNoteCreated` har `incidentState` i `data`. Et notat som publiseres for seg selv, beholder sin vanlige melding, og det gjør også oppdateringsvarslingen for en redigering.

**Å publisere notatet krever sin egen tillatelse.** Å endre tilstanden og å publisere et offentlig notat er separate tillatelser (**Create Incident State Timeline** og **Create Incident Status Page Note** i en egendefinert rolle; de innebygde hendelses- og prosjektrollene har begge). Å endre tilstanden krever ingen tillatelse til å redigere hendelsen: se [Endre en tilstand](/docs/permissions/index#endre-en-tilstand). Noen som kan endre tilstanden til en hendelse, men ikke publisere offentlige notater, får ikke tilbudt **Legg til et offentlig notat** i dialogen eller i massehandlingen **Endre tilstand**. En tilstandsendring de sender med et notat via API-et, avvises i sin helhet med en melding som sier at tilstanden ikke ble endret, og hvorfor, slik at en endring aldri registreres som meddelt av et notat som aldri ble publisert. Utelat notatet, så går endringen gjennom. Varsler, varselepisoder og hendelsesepisoder tilbyr i stedet et privat notat med en tilstandsendring (**Legg til et privat notat**), og det fungerer på samme måte: å publisere det krever notatets egen tillatelse (**Create Alert Internal Note**, **Create Alert Episode Internal Note** eller **Create Incident Episode Internal Note** i en egendefinert rolle; de innebygde varsel-, hendelses- og prosjektrollene har dem), og en tilstandsendring som sendes med et privat notat av noen uten den tillatelsen, avvises i sin helhet, så tilstanden ikke endres.

**En privat hendelses tilstandsendring bærer et privat notat.** En privat hendelse tar ingen offentlige notater, så dialogen for tilstandsendring bretter inn **Legg til et privat notat** i stedet for **Legg til et offentlig notat**, spør ikke om abonnenter og tilbyr notatet til den som kan publisere et privat notat på den. Massehandlingen **Endre tilstand** legger notatet sitt til som et privat notat på hver private hendelse den flytter, og gir ingen beskjed om dem. En tilstandsendring sendt gjennom API-et med et offentlig notat på en privat hendelse avvises i sin helhet: "The state was not changed: it comes with a public note, and this incident is private, so public notes cannot be added to it. Post the note as a private note, or leave it out."

**Sendt betyr at hver abonnent fikk den sendt.** Jobben venter på hver melding og teller den som sendt eller feilet, per statusside og kanal, og radens statusmelding nevner de tallene. Én feilet melding, eller en sending som gikk tom for tid eller ble avbrutt, gjør raden til **Mislyktes**. Se [Abonnenter og kunngjøringer](/docs/status-pages/subscribers#sjekk-hva-som-ble-sendt).

For hvem som mottar dem, og hvordan malene velges, se [Abonnenter og kunngjøringer](/docs/status-pages/subscribers).

## Hold en hendelse borte fra statussiden

Fire separate ting avgjør om en hendelse i det hele tatt står på en offentlig side, og alle fire må være sanne:

- **Vis hendelser** (`showIncidentsOnStatusPage`) på selve statussiden.
- **Synlig på statussiden** (`isVisibleOnStatusPage`) på hendelsen — en bryter på hendelsens side **Innstillinger**. Den er sann som standard og er ikke med i veiviseren for å erklære; et monitorkriterium kan sette den med **Vis hendelse på statussiden**. En hendelse som erklæres skjult, gir ingen abonnent beskjed når den opprettes; slår du bryteren på senere, tilbyr redigeringsskjemaet **Varsle abonnenter om at denne hendelsen er opprettet**. Se [Opprette en hendelse](/docs/incidents/declaring-incidents).
- **Siden er innenfor hendelsens rekkevidde.** Siden viser en av hendelsens monitorer og er, hvis hendelsen er begrenset til noen statussider, en av dem. En side med **Vis bare hendelser som er begrenset til denne siden** slått på viser bare hendelsene som er begrenset til den. Se [Én statusside per målgruppe](/docs/status-pages/one-status-page-per-audience).
- **Den gjeldende tilstanden står over den løste tilstanden.** Det er dette som fjerner en hendelse fra den aktive delen: statussidens spørring henter hendelser der den gjeldende tilstanden står over den løste tilstanden din, så den løste tilstanden og enhver senere tilstand tar hendelsen bort. Du arkiverer eller lukker ingenting — du løser den, og den går over i historikken.

**Private hendelser vises aldri.** Å slå på **Privat hendelse** skjuler hendelsen for alle statussider, uansett bryterne ovenfor, og begrenser den til eierne pluss Prosjektadministratorer og Prosjekteiere. Ingenting om den når heller en abonnent på en statusside: ikke opprettelsen, ikke tilstandsendringene, ikke de offentlige notatene og ikke etteranalysen. Bildene i beskrivelsen, etteranalysen, de egendefinerte feltene og de offentlige notatene kan ikke ses av alle mens den er privat. Den tar heller ingen offentlige notater: se [Private hendelser tar bare private notater](/docs/incidents/notes-owners-and-feed#private-hendelser-tar-bare-private-notater).

De to bryterne holdes i takt, så hendelsens side **Innstillinger** alltid viser hva statussidene gjør:

- Å gjøre en hendelse privat slår av **Synlig på statussiden** samtidig.
- Å slå på **Synlig på statussiden** mens hendelsen forblir privat, lar den stå slått av. For å publisere en privat hendelse slår du av **Privat hendelse** og på **Synlig på statussiden** — i én lagring eller den ene etter den andre.

Dette gjelder uansett hvordan hendelsen skrives: dashbordet, API-et, Terraform, en arbeidsflyt, en monitor, en hendelsesmal eller en personvernregel. En verdi som sendes som tekst, som `"true"`, teller som `true`. Én skriving til mange hendelser som slår på **Synlig på statussiden** — **Update Many** i en arbeidsflyt for eksempel — viser dem som ikke er private, og lar hver private forbli skjult. Hver hendelse avgjøres slik den er når skrivingen når den, så en endring av personvernet som lander i samme øyeblikk, aldri blir forbigått: en hendelse lagres aldri som både privat og synlig. En hendelse som opprettes privat, opprettes skjult og gir ingen abonnent beskjed om at den er opprettet.

**Episoder følger samme regel.** En privat hendelsesepisode er skjult for alle statussider, uansett hva bryteren **Synlig på statussiden** sier, og abonnentene hører ingenting om den. På episodens side **Innstillinger** sier bryteren det og forblir slått av mens episoden er privat. En privat hendelse bringer aldri episoden sin inn på en statusside: en episode når bare en side gjennom hendelser som ikke er private.

:::details Oppgradering fra en versjon uten disse reglene
Hendelser og episoder som er lagret som private med **Synlig på statussiden** fortsatt slått på fra før disse reglene, får den slått av når du oppgraderer. Ingenting sendes til noen. Bildene en slik hendelse eller episode hadde gjort synlige for alle, gjøres private igjen, med mindre noe statussidene dine viser, fortsatt har dem i seg. Det samme gjelder bildene i offentlige notater på hendelser, episoder og vedlikeholdshendelser som statussidene dine ikke viser, og som før forble synlige for alle.
:::

Hvor mye løst historikk siden beholder, er en innstilling på statussiden, ikke på hendelsen. Se [Statusside – ressurser og grupper](/docs/status-pages/resources-and-groups) for hvordan monitorer på siden avgjør hvilke hendelser som i det hele tatt vises.

## Neste steg

:::cards
- [Opprette en hendelse](/docs/incidents/declaring-incidents): Velg en starttilstand og en alvorlighetsgrad når du erklærer.
- [Hendelsesnotater, eiere og feed](/docs/incidents/notes-owners-and-feed): Publiser det offentlige notatet som følger med en tilstandsendring.
- [Hendelsesinnstillinger og automatisering](/docs/incidents/settings): Mål tiden mellom tilstander, og samsvar med alvorlighetsgrader i regler.
- [Abonnenter og kunngjøringer](/docs/status-pages/subscribers): Hvem som får meldingene en tilstandsendring sender.
:::

# Etikett- og eierregler

Etikettregler og eierregler holder orden på ressursene dine for deg. En **etikettregel** setter etiketter på hver ny ressurs den treffer, og en **eierregel** legger til brukere og team som eiere: slik får en ny databasehendelse etiketten _Database_ og eies av databaseteamet, uten at noen trenger å huske det.

:::cards
- [Opprett en regel](#opprett-en-regel): To trinn: hva regelen treffer, og deretter hva den legger til.
- [Arv etiketter og eiere](#arv-etiketter-og-eiere): Gi videre det en hendelses monitorer, verter og tjenester bærer.
- [Når regler kjører](#når-regler-kjører): Nye ressurser, og **Kjør nå** for dem du allerede har.
:::

## Slik fungerer det

Regler kjører når en ressurs opprettes. Hver aktivert regel sjekker betingelsene sine mot den nye ressursen, og hver regel som treffer, legger til det den legger til.

```mermaid title="Hva som skjer når en ressurs opprettes"
flowchart TB
    C["En ressurs opprettes"] --> R["Hver aktivert regel<br/>for den typen ressurs"]
    R --> M{"Treffer betingelsene?"}
    M -->|"Nei"| X["Ingenting lagt til"]
    M -->|"Ja"| A["Etiketter eller eiere lagt til"]
    A --> N["Eiere varslet hvis<br/>Varsle eiere er på"]
```

Etiketter og eiere er det du filtrerer og grupperer ressurser etter, de avgjør hvem OneUptime varsler om dem, og hva [tillatelser begrenset til etiketter eller egne ressurser](/docs/permissions/index) når. Regler holder dem konsekvente uten at noen trenger å huske det.

## Hvor du finner reglene

Hvert produkt med etiketter og eiere har begge typene under **Innstillinger** (for monitorer, statussider, hendelser, varsler, planlagt vedlikehold og Datasikkerhet under **Regler**): monitorer, hendelser og hendelsesepisoder, varsler og varselepisoder, vedlikeholdshendelser, statussider, tjenester, verter, Kubernetes-klynger, Docker-verter, Docker Swarm-klynger, Podman-verter, Proxmox-klynger, OpenStack-skyer, VMware vCentre, Ceph-klynger, lagringsmatriser, databaser, datalagre, tabeller, køer, IoT-flåter, serverløse funksjoner, skyressurser, RUM-applikasjoner, dashbord, vaktpolicyer, vaktplaner, policyer for innkommende anrop, arbeidsflyter, runbooks, nettverksenheter og SLO-er.

Etikettregler for monitorer ligger for eksempel under **Monitorer → Regler → Etikettregler**, og etikettregler for SLO-er under **SLOs → Innstillinger → Etikettregler**. **Innstillinger** og **Regler** er slått sammen i sidemenyen fra start: klikk på tittelen til delen for å åpne den. Sidene for hendelser og varsler har en fane **Hendelsesregler** (eller **Varselsregler**) og en fane **Episoderegler**.

## Opprett en regel

Alle etikett- og eierregler opprettes på samme måte, i to trinn.

:::steps
### Åpne listen over regler

Åpne produktets side **Etikettregler** eller **Eierregler**, og klikk på knappen for å opprette, som er oppkalt etter regelen, for eksempel **Opprett Monitor Label Rule**.

### Velg hva regelen treffer

I trinnet **Treff** starter **Gjelder for** på alle nye ressurser, for eksempel **Alle verter** i en vertsregel. For å snevre inn regelen velger du **Bare verter som oppfyller betingelsene** og fyller ut betingelsen som åpnes; klikk på **Legg til betingelse** for hver annen betingelse ressursen må oppfylle. Med to eller flere velger du **Samsvar med alle** eller **Samsvar med én**. En etikettregel for hendelser eller varsler kan også treffe på **Monitortype**, så alt sertifikatmonitorene dine melder, får den samme etiketten.

### Velg hva regelen legger til

I trinnet **Etiketter** velger du **Etiketter å legge til**. I en eierregel heter trinnet **Eiere**: **Legg til eier** åpner én liste med personer og team.

**Navn** fylles ut fra det du velger (_Legg til Production_, _Legg til Platform som eiere_), og følger valgene dine til du skriver et eget navn. En regel som bare arver, får i stedet navn etter det den arver fra (se nedenfor).

### Sjekk de sammenslåtte feltene

**Flere felt** inneholder den valgfrie **Beskrivelse** og, i en eierregel, **Varsle eiere**, som er på som standard: eierne en regel legger til, får den samme varslingen «du er lagt til som eier» som en eier som legges til manuelt. Slå det av for å legge til eiere uten å varsle dem.

### Lagre regelen

I det siste trinnet klikker du igjen på knappen som er oppkalt etter regelen, for eksempel **Opprett Monitor Label Rule**. Regelen starter som aktivert, og listen viser den med et grønt merke **Aktivert**.
:::

En ny regel må legge til noe: minst én etikett (eller eier) eller, i en regel for hendelser, varsler eller planlagt vedlikehold, noe den arver (se nedenfor). For å sette en regel på pause uten å slette den slår du av **Aktivert** i redigeringsskjemaet; listen viser da et grått merke **Deaktivert**. På en eierregel for hendelser eller varsler holder det også med et team under **Oppretterens team**.

### Uansett hvordan regelen opprettes

Det samme gjelder for en regel som opprettes via API-et, Terraform, en arbeidsflyt eller en [import av etikettregler](/docs/configuration/label-rule-import-export): OneUptime avviser en ny regel som ikke legger til noe, med én melding som nevner feltene som må fylles ut. Meldingene er på engelsk på alle språk.

| Regel | Melding |
| --- | --- |
| Etikettregel | This label rule adds nothing. Choose at least one label in Labels to Add. |
| Etikettregel for hendelser, varsler eller planlagt vedlikehold | This label rule adds nothing. Choose at least one label in Labels to Add, or turn on an Inherit Labels switch. |
| Eierregel | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams. |
| Eierregel for hendelser eller varsler | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, a team in Creator's Teams, or turn on an Inherit Owners switch. |
| Eierregel for planlagt vedlikehold | This owner rule adds nothing. Choose at least one user or team in Owner Users or Owner Teams, or turn on an Inherit Owners switch. |

- **API**: sett `labelsToAdd` (eller `ownerUsers` / `ownerTeams`) til minst én post i prosjektet, eller en av regelens brytere `inheritLabelsFrom…` (`inheritOwnersFrom…`) til `true`, en JSON-boolean. På en eierregel for hendelser eller varsler holder det også med et team i `creatorTeams`.
- **Terraform**: en ressurs for en etikett- eller eierregel som ikke legger til noe, feiler ved `terraform apply` med meldingen over. Gi den `labels_to_add` (eller `owner_users` / `owner_teams`), eller slå på en av arvebryterne.

Regler du allerede har, røres ikke: se [Rediger en regel](#rediger-en-regel).

## Arv etiketter og eiere

Regler for hendelser, varsler og planlagt vedlikehold kan også gi videre det ressursene en hendelse berører, bærer. Under **Etiketter å legge til** (eller **Eiere**) inneholder den sammenslåtte delen **Arv etiketter** (eller **Arv eiere**) seks brytere:

- **Arv etiketter fra monitorer**: hver etikett på hendelsens monitorer settes også på hendelsen. Et varsel har én monitor, så i en varselregel heter bryteren **Arv etiketter fra monitor** (og i en eierregel for varsler **Arv eiere fra monitor**).
- **Arv etiketter fra verter**, **Arv etiketter fra Kubernetes-klynger**, **Arv etiketter fra Docker-verter**, **Inherit Labels From Podman Hosts** og **Arv etiketter fra tjenester** gjør det samme for de ressursene.

Eierregler har de samme seks bryterne for eiere (**Arv eiere fra monitorer** og så videre). Så lenge ingen bryter er på, forteller den sammenslåtte delen hva den er til; i en regel som arver, åpner den seg av seg selv. Episoderegler har ingen arvebrytere.

En regel som arver, kan la **Etiketter å legge til** (eller **Eiere**) stå tom: den legger til det den arver. En slik regel får navn etter det den arver fra:

| Brytere slått på | Navn |
| --- | --- |
| **Arv etiketter fra monitorer** | _Arv etiketter fra: monitorer_ |
| **Arv etiketter fra monitorer** og **Arv etiketter fra verter** | _Arv etiketter fra: monitorer, verter_ |
| **Arv etiketter fra monitor**, i en varselregel | _Arv etiketter fra: monitor_ |

Navnet følger bryterne til du velger en etikett (da får regelen navn etter etikettene sine) eller skriver et eget navn.

### Oppretterens team

En eierregel for hendelser eller varsler har én oppføring til, sist i delen **Arv eiere**: **Oppretterens team**, en liste over team. Når personen som erklærer en samsvarende hendelse, eller oppretter et samsvarende varsel, er medlem av et team på listen, blir det teamet også eier. Det er en liste og ikke alle personens team, fordi folk som standard blir med i prosjektets team **Medlemmer**, og å gjøre alle til eiere hjelper ingen. En hendelse eller et varsel som en monitor, en arbeidsflyt, et skjema eller en API-nøkkel oppretter, har ingen oppretter og får ingen av disse teamene. De varsles slik regelens **Varsle eiere** sier, og en regel som bare legger til dem, heter _Legg til oppretterens team som eier_. Gjennom API-et er listen `creatorTeams`.

Personen som erklærer en hendelse eller oppretter et varsel, blir en av eierne uansett hva reglene sier, og opprettingsskjemaene nevner i sammendraget hver eierregel som vil kjøre, og hvem den vil legge til: se [Hvem som eier den](/docs/incidents/declaring-incidents#hvem-som-eier-den).

## Rediger en regel

Redigeringsskjemaet til en regel har de samme to trinnene og legger til bryteren **Aktivert**. Det krever ikke det regelen legger til: en regel som ble lagret før OneUptime spurte (via API-et, Terraform, en import eller det gamle skjemaet), legger kanskje ikke til noe i det hele tatt, og en redigering kan fjerne alt en regel legger til.

En slik regel kan fortsatt gis nytt navn, slås av eller slettes, også via API-et og Terraform. Listen merker en regel som ikke legger til noe, med **Legger ikke til noe** ved siden av statusen, og det samme gjør regelens egen side. Rediger den for å velge hva den legger til, eller slett den.

En regel der alle etikettene den samsvarer med, er slettet, slås av i stedet for å samsvare med alle ressurser, og listen merker den med **Begrenset til slettede poster** ved siden av statusen. Rediger den for å velge hva den samsvarer med, og slå den deretter på. Se [Når postene en regel er begrenset til, slettes](/docs/incidents/settings#når-postene-en-regel-er-begrenset-til-slettes).

## Når regler kjører

Hver aktivert regel kjører når en ressurs opprettes, fra dashbordet eller via API-et, og hver regel som treffer, legger til det den legger til:

- Treffer flere regler, legger alle til sine etiketter og eiere.
- En regel fjerner aldri noe: verken etiketter eller eiere noen har lagt til manuelt, eller dem den selv har lagt til.
- En deaktivert regel gjør ingenting.

En regel du skriver i dag, gjelder ressursene som opprettes etterpå. For å bruke den på dem du allerede har, bruker du **Kjør nå**: se [Kjøre regler på eksisterende ressurser](/docs/configuration/run-rules-now). Etikettregler kan også kopieres mellom prosjekter: se [Importere og eksportere etikettregler](/docs/configuration/label-rule-import-export).

## Mønstre

Et mønster i en regels betingelser er et regulært uttrykk i JavaScripts syntaks, som `^checkout-.*`, og skiller ikke mellom store og små bokstaver. OneUptime kjører det på en tid som bare vokser med teksten det leser, uansett hvordan mønsteret er skrevet. Lookaheads og lookbehinds virker, som `^prod-(?!test)` og `(?<=db-)\d+`.

To slags mønstre kan ikke kjøres på den måten. En regel med ett av dem avvises når du lagrer den, fra dashbordet, API-et, Terraform eller en import, med en melding som sier hva du må endre:

- En tilbakereferanse, som `\1` eller `\k<name>`, som treffer igjen det en tidligere gruppe traff.
- Et mønster som er for stort til å kjøres, som ett som gjentar en del tusenvis av ganger.

En regel som tidligere er lagret med ett av dem, treffer ingenting før du endrer mønsteret dens. Det gjelder for alle slags regler med mønstre, ikke bare etikett- og eierregler.

Et prosjekts regler av én sort deler også en arbeidskvote for hver ressurs de sjekker. Den er langt større enn virkelige regler trenger: ti tusen enkle mønstre får plass i den, og hver tekst reglene leser, som en lang beskrivelse, øker den i forhold til sin lengde. En regel der mønstrene trenger mer enn det som er igjen, treffer ikke den ressursen, heller ikke når betingelsen er at en tekst ikke treffer. En personvernregel som ikke kan sjekkes helt, teller i stedet som et treff: hendelsen, varselet eller episoden gjøres privat, og feeden dens nevner reglene som ikke kunne sjekkes.

## Regler skrevet via API-et eller Terraform

Dashbordet lagrer hva en regel gjelder for, som betingelser i regelens felt `criteria`. API-et, Terraform, CLI-en og arbeidsflyter kan også skrive dem, eller skrive én innstilling for hver ting regelen ser på, som `hostNamePattern` eller `hostLabels` i en vertsregel. Disse to sier det samme:

```json
{ "hostNamePattern": "^db-" }
```

```json
{
  "criteria": {
    "schemaVersion": 1,
    "filterCondition": "All",
    "filters": [
      {
        "field": "hostNamePattern",
        "operator": "MatchesPattern",
        "value": "^db-"
      }
    ]
  }
}
```

En regel som har `criteria`, følger bare dem, og det som ble skrevet sist, gjelder. Slik er det for alle slags regler, ikke bare etikett- og eierregler:

- **En innstilling som skrives til en regel med betingelser**, erstatter det de sa om den. `criteria` blir `null`, og regelens andre innstillinger inneholder det betingelsene sa.
- **Innstillinger kan ikke si alt**: for eksempel verken **Samsvar med én** eller **Inneholder ikke**. En endring som ville miste en slik betingelse, avvises med en melding som sier hva du skal sende i stedet.
- **`criteria` og innstillinger sendt sammen** må si det samme, ellers avvises forespørselen.
- **For å følge innstillinger igjen** sender du dem sammen med `criteria` som `null`.

Å lagre en regel i dashbordet endrer bare hva den gjelder for hvis du endrer betingelsene. Gjør noen det, og Terraform styrer regelen, viser neste plan forskjellen, og neste `terraform apply` setter regelen tilbake til det filen sier. Blir den avvist, fordi de nye betingelsene sier noe innstillinger ikke kan, legger du `criteria` i filen eller erstatter regelen med en ny: `terraform apply -replace`.

## Neste steg

:::cards
- [Kjøre regler på eksisterende ressurser](/docs/configuration/run-rules-now): Bruk en regel på ressursene du allerede har.
- [Importere og eksportere etikettregler](/docs/configuration/label-rule-import-export): Kopier etikettregler mellom prosjekter som JSON.
- [Hendelsesinnstillinger og automatisering](/docs/incidents/settings): De andre reglene en hendelse kan kjøre.
- [Etikett- og eierregler for SLO-er](/docs/slo/label-and-owner-rules): Hva SLO-regler treffer på.
:::

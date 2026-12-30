# Revisjonslogger

Revisjonsloggen registrerer hvem som endret hva i prosjektet ditt: hver opprettelse, endring og sletting av ressursene den dekker, med verdiene før og etter, og hver gang noen logger på eller logger ut. Bruk den til å finne ut hvem som slo av en monitor eller endret en API-nøkkel, hvem som logget på og hvorfra, og til å føre dokumentasjon for compliance-gjennomganger. Den er en del av Enterprise-abonnementet i OneUptime Cloud og av Enterprise Edition når du selvhoster.

:::cards
- [Slå på revisjonslogging](#slå-på-revisjonslogging): Den er av fra start i alle prosjekter.
- [Les revisjonsloggen](#les-revisjonsloggen): Hvem endret hva, og når.
- [Hva som registreres](#hva-som-registreres): Ressursene og handlingene den dekker.
- [Pålogginger og økter](#pålogginger-og-økter): Hvem som logget på, og hvordan hver økt endte.
- [Hvor lenge oppføringer beholdes](#hvor-lenge-oppføringer-beholdes): Fra 7 til 180 dager.
:::

## Slik blir en endring til en oppføring

```mermaid title="Om en endring registreres"
flowchart TB
    change["En ressurs opprettes,<br/>endres eller slettes"] --> covered{"En ressurs som<br/>revisjonsloggen dekker?"}
    covered -->|"Nei"| skipped["Ikke registrert"]
    covered -->|"Ja"| eligible{"Enterprise-abonnement<br/>eller Enterprise-lisens?"}
    eligible -->|"Nei"| skipped
    eligible -->|"Ja"| enabled{"Revisjonslogging<br/>slått på?"}
    enabled -->|"Nei"| skipped
    enabled -->|"Ja"| entry["En oppføring: hvem, hva,<br/>når og endringene"]
    entry --> expired["Slettet når<br/>oppbevaringen utløper"]
```

- **Den er av fra start.** Et prosjekt registrerer ingenting før noen slår på revisjonslogging, og ingenting fra før det øyeblikket.
- **Den registrerer hva folk gjør.** En endring gjort av en person, en API-nøkkel, en MCP-klient eller en arbeidsflyt registreres. En endring OneUptime selv gjør, som fra en bakgrunnsjobb, utelates, med mindre du slår på **Lagre systemhendelser**.
- **Oppføringer kan ikke endres.** Ingen kan redigere eller slette en oppføring, verken i dashbordet eller via API-et. En oppføring forsvinner først når oppbevaringen utløper.

## Før du begynner

- **I OneUptime Cloud: Enterprise-abonnementet.** På andre abonnementer viser revisjonsloggens sider hva funksjonen gjør og hvordan du får den.
- **Når du selvhoster: Enterprise Edition**, med en lisens som inkluderer revisjonslogger. Se [Enterprise Edition](/docs/self-hosted/enterprise).
- **En rolle som kan lese revisjonsloggen.** Prosjekteier, Prosjektadministrator, Innstillingsadministrator eller tillatelsen **Read Audit Log**. En oppføring viser verdiene i et felt bare hvis du kan lese feltet på selve ressursen, og navnet på en ressurs bare hvis du kan lese ressursen. Å slå på revisjonslogging og endre innstillingene krever en Prosjekteier, en Prosjektadministrator eller tillatelse til å redigere prosjektet.

## Slå på revisjonslogging

:::steps
### Åpne innstillingene for revisjonsloggen

Gå til **Prosjektinnstillinger → Sikkerhet → Revisjonslogger** og åpne **Innstillinger**-fanen. **Sikkerhet** er som standard sammenslått i sidemenyen: klikk på den for å åpne den.

### Rediger innstillingene

Klikk på **Rediger innstillinger for revisjonslogger**.

### Slå den på

Slå på **Aktiver revisjonslogger**, angi **Oppbevaring (dager)**, og velg om du vil **Lagre systemhendelser**. Klikk på **Lagre endringer**.
:::

| Innstilling | Startverdi | Hva den gjør |
| --- | --- | --- |
| **Aktiver revisjonslogger** | Av | Registrerer fra nå av endringer i prosjektets ressurser. |
| **Oppbevaring (dager)** | 7 | Hvor mange dager hver oppføring beholdes: fra 7 til 180. |
| **Lagre systemhendelser** | Av | Registrerer også endringene OneUptime selv gjør, som ingen person eller nøkkel har startet. |

En endring av disse innstillingene trer i kraft innen ett minutt.

## Les revisjonsloggen

**Prosjektinnstillinger → Sikkerhet → Revisjonslogger** viser hver oppføring i prosjektet, nyeste først:

| Kolonne | Hva den viser |
| --- | --- |
| **Når** | Hvor lenge siden, med dato og klokkeslett. |
| **Handling** | `Create`, `Update` eller `Delete`, `Download` for en pakkeopptaksfil som noen har lastet ned, eller `Sign In`, `Sign-In Failed`, `Sign Out`, `Session Timeout` eller `Session Revoked` for en pålogging eller en økt. |
| **Ressurs** | Ressursens navn, som åpner den så lenge den finnes, og typen. |
| **Aktør** | Hvem som gjorde endringen: en person, en API-nøkkel, en arbeidsflyt eller `System` for en endring OneUptime selv gjorde. En persons endring via en MCP-klient nevner hvilken. En arbeidsflyts endring sier hva den kjørte som og med hvems tillatelser. |
| **Endringer** | Hvor mange felt som ble endret, eller registrert ved en opprettelse eller sletting. For en pålogging eller en økt: hvordan det ble logget på, hvorfor det mislyktes, eller hvorfor økten sluttet. Klikk for å se hvert felt. |

Filtrer etter **Ressurstype**, **Ressursnavn**, **Handling**, **Bruker-e-post**, **User Type**, **Arbeidsflyt kjørt som**, **Arbeidsflytens tillatelser gitt av** eller **Tid**. En endring viser bare feltene som ble endret, før og etter, og en lagring som ikke endrer noe, legger ikke til noen oppføring.

Et felt som peker til en annen ressurs, for eksempel statusen til en monitor, viser ressursens nåværende navn med ID-en under. En ressurs du ikke kan lese, viser **Navn skjult**, og en som er slettet siden, viser **Slettet**.

En ressurs uten eget navn får navn etter det som navngir den i OneUptime: et unntak etter typen og begynnelsen av meldingen, med ID-er, adresser og alt som ligner en hemmelighet maskert, en kjøring av en runbook etter runbooken, telefonnummeret til en policy for innkommende anrop etter nummeret, og en mal eller et domene etter sitt eget navn.

Monitorer, hendelser, varsler, statussider, SLO-er og mange andre ressurser har også sin egen side **Revisjonslogger** i en sammenslått seksjon av sidemenyen, som **Avansert**. Den viser bare den ressursens oppføringer, sammen med oppføringene for det som hører til den: siden til et SLO viser også reglene og eierne.

Reglene til et produkt har også en egen side, sist i menyseksjonen som viser dem: **Revisjonslogger** i en seksjon **Regler**, som **Hendelser → Regler → Revisjonslogger**, og **Revisjonslogger for regler** i en seksjon **Innstillinger** med eier- og etikettregler, som **Verter → Innstillinger → Revisjonslogger for regler**. Den viser alle reglene til produktet, også slettede. Runbook-regler er én type regel for varsler, hendelser og vedlikeholdshendelser, så historikken deres ligger under **Runbooks → Innstillinger → Revisjonslogger for regler**.

## Hva som registreres

Alt folk oppretter, endrer eller sletter i et prosjekt, registreres: monitorer, hendelser, varsler, statussider, arbeidsflyter og trinnene deres, køer, dashbord, vaktpolicyer, team og hvem som er med i dem, API-nøkler og alle innstillinger. **Ressurstype** sier hva en oppføring gjelder, for eksempel `Monitor`, `Workflow` eller `Queue`.

| Registreres ikke | Hvorfor |
| --- | --- |
| Logger over meldinger | Hver av dem er allerede registreringen av en e-post, SMS, en samtale, en pushvarsling eller en chatmelding OneUptime har sendt eller mottatt. |
| Registreringer av kjøringer | Hver av dem er allerede registreringen av en kjøring av en arbeidsflyt, en vakteskalering, en skanning, en import eller en AI-kjøring. |
| Det agenter og telemetri rapporterer | Oppdagede ressurser, målinger og forbruk endrer seg med hver rapport, ikke fordi noen har endret dem. |
| Aktivitetsfeeder | En feed viser endringer som revisjonsloggen allerede registrerer. |
| OneUptimes arbeidstilstand | Jobber i kø og annen tilstand OneUptime holder mens det arbeider. |
| En persons egen varslingsoppsett | Hver persons adresser, numre og «Slik når man meg» tilhører bare dem. |
| En persons egne preferanser | Produktene hver person fester i sin egen øverste linje, tilhører bare dem, og bare de ser dem. |

Det registreres også når en administrator legger til eller fjerner en varslingsmetode eller en regel i «Slik når man meg» på en annens konto, uten selve adressen eller nummeret.

Felt som bare OneUptime skriver, for eksempel når en vert sist ble sett, utelates fra alle oppføringer, og det samme gjør felt som ingen kan lese. Når OneUptime skriver et av dem fordi noen ba om det, for eksempel når et unntak slås sammen med et annet eller en webhook-URL tilbakestilles, registrerer oppføringen det som den personens endring. Nøkler, tokener og passord registreres som `[REDACTED]`: oppføringen viser at de er endret, aldri verdien deres. Trinnene i en arbeidsflyt registreres som det som endret seg, med navnene på et trinns innstillinger, men aldri det som ble skrevet inn i dem, og å flytte et trinn på lerretet registreres ikke.

Det OneUptime gjør fordi noen ba om det, registreres også som deres endring, enten prosjektet lagrer systemhendelser eller ikke:

- Å starte, godkjenne, fullføre, hoppe over og avbryte en kjøring av en runbook. Trinnene registreres som det som ble gjort med hvert av dem, for eksempel `Approved "Restart the API" (step 3)`, aldri med det et trinn skrev ut.
- Det en regel endrer når noen kjører den: etikettene og eierne den legger til, postene en personvernregel gjør private, enhetene en regel for stedstildeling flytter, enhetene og monitorene en regel for automatisk import oppretter, og det en monitorregel på en statusside eller en SLO endrer på siden eller SLO-en.
- Å kjøpe, knytte til og frigi telefonnummeret til en policy for innkommende anrop.
- Å løse et datavarsel som noen markerer som forventet eller som ikke et problem.
- Å tilbakestille lenken til en kalenderfeed.
- Teamene noen blir med i når de logger på med SSO.

Det en regel gjør av seg selv, er OneUptimes egen endring og registreres når **Lagre systemhendelser** er slått på: etiketter og eiere en regel legger til når en post opprettes, og en post den da gjør privat; enhetene og monitorene en regel for automatisk import oppretter fra nye skanneresultater; og det en monitorregel på en statusside eller en SLO endrer når en regel, en monitor eller en etikett lagres.

Å tilbakestille AI-agenten til en vert, en klynge eller en skykonto registreres på ressursens egen side **Revisjonslogger**, som endringen av `aiAgentResetAt` gjort av den som tilbakestilte den: hvem, og når. Det samme gjelder å lage en nøkkel til AI-agenten for en skykonto: nøklene vises som endret, aldri med en nøkkel eller en hash. Det en agent rapporterer når den kobler til og melder seg, holdes utenfor, som før.

## Pålogginger og økter

Hver gang et medlem av prosjektet logger på OneUptime, registrerer revisjonsloggen det, og igjen når den økten slutter. En pålogging gjelder OneUptime, ikke ett prosjekt, så alle prosjektene personen er medlem av, registrerer den.

| Handling | Når den registreres |
| --- | --- |
| `Sign In` | Noen logger på: med passord eller en innloggingslenke, en passnøkkel, Google, Microsoft, Vercel eller enkel pålogging. |
| `Sign-In Failed` | Noen prøver å logge på en eksisterende konto og mislykkes: feil passord, autentiseringskode, reservekode eller sikkerhetsnøkkel, en blokkert eller ubekreftet konto, eller en enkel pålogging som OneUptime avviste. |
| `Sign Out` | Personen logger ut. |
| `Session Timeout` | OneUptime avslutter økten fordi tiden er ute: inaktivitetsperioden eller øktlengden en serveradministrator har angitt, eller 30 dager uten bruk. |
| `Session Revoked` | OneUptime avslutter økten fordi passordet ble endret, kontoen ble blokkert, eller en serveradministrator tilbakestilte eller krevde tofaktorautentisering. |

For en slik oppføring er **Ressurs** økten, navngitt etter enheten den logget på fra, for eksempel `Chrome 130 on macOS`. **Aktør** er personen økten tilhører, så filtrering etter **Bruker-e-post** finner alle påloggingene og øktene deres. Detaljene sier hvordan de logget på og med hvilken andre faktor, IP-adressen og stedet, og for en økt som er avsluttet, når den logget på, når den sist ble brukt og når den utløp. Et prosjekts egen SSO-leverandør nevnes bare i revisjonsloggen til det prosjektet.

En `Sign-In Failed`-oppføring gjelder forsøket og er navngitt etter enheten det kom fra. **Aktør** er kontoen forsøket ble gjort på: den som gjorde det, har ikke bevist at de er den personen. Detaljene sier hvorfor det mislyktes, hvordan de prøvde å logge på, IP-adressen og stedet, aldri hva som ble skrevet. Et forsøk på en e-postadresse som ingen konto har, registreres ikke, og at et forsøk registreres, endrer verken hva påloggingssiden svarer, eller hvor raskt. For at en flom av forsøk ikke skal kunne fylle revisjonsloggen, registreres de første 10 mislykkede forsøkene på en konto i løpet av en time hver for seg. Resten telles, og kontoens neste oppføring sier hvor mange forsøk den står for, og når det første av dem ble gjort.

Leserne av en privat statusside registreres også, bare i statussidens prosjekt: hver pålogging med passord, en innloggingslenke eller statussidens enkle pålogging, hver utlogging, og hver økt OneUptime avslutter fordi leserens passord ble endret, eller fordi statussiden ikke lenger godtar måten den logget på. Oppføringene deres står også på statussidens egen side **Revisjonslogger**. **Aktør** er leseren, med e-postadressen sin, og **Ressurs** er leserens økt.

Pålogginger og økter registreres enten prosjektet lagrer systemhendelser eller ikke. En utløpt øktlengde eller 30 dager uten bruk registreres innen noen minutter. En utløpt inaktivitetsperiode i nettleseren, eller i en versjon av mobilappen nyere enn 1.6.0, registreres innen 35 minutter, enten personen kommer tilbake eller ikke. I mobilappen versjon 1.6.0 og eldre registreres den neste gang appen kontakter OneUptime.

## Hvor lenge oppføringer beholdes

Hver oppføring beholdes i den **Oppbevaring (dager)** prosjektet hadde da den ble registrert, og slettes deretter. Den slutter å vises så snart oppbevaringen dens er ute, og slettes fra disken ved første midnatt (servertiden til ClickHouse) etter det. En ny oppbevaring gjelder for nye oppføringer: oppføringene som allerede er registrert, beholder datoene sine. Også gjennom API-et er en oppbevaring et helt antall dager fra 7 til 180: alle andre verdier avvises.

For å beholde oppføringer i mer enn 180 dager sender du dem etter hvert som de registreres til din egen lagring eller ditt SIEM: se [Eksport av revisjonslogg](/docs/configuration/audit-log-export). Du kan også lese dem via API-et med en API-nøkkel som har **Read Audit Log**, og lagre dem der du trenger dem. Se [OneUptime API-referanse](/docs/api-reference/api-reference).

## Når abonnementet eller lisensen ikke lenger inkluderer revisjonslogger

- **I OneUptime Cloud** slutter et prosjekt som forlater Enterprise-abonnementet å registrere, og revisjonsloggsidene viser oppgraderingskortet til det er tilbake på abonnementet.
- **Når du selvhoster**, slutter revisjonslogging å registrere når Enterprise-prøveperioden eller fristen slutter uten en lisens, eller når lisensen ikke inkluderer revisjonslogger. Revisjonsloggen viser det i rødt. Oppføringer som allerede er registrert, beholdes, og registreringen fortsetter med de samme innstillingene så snart en lisens aktiveres. Se [Når en lisens utløper eller mangler](/docs/self-hosted/enterprise#når-en-lisens-utløper-eller-mangler).

## Feilsøking

:::details Revisjonsloggen er tom
Revisjonslogging er av fra start og registrerer ingenting fra før den ble slått på. Hvis listen sier at revisjonslogging er av, følger du lenken til innstillingene og slår den på. Ellers endrer du en monitor eller en hendelse og oppdaterer listen.
:::

:::details En endring mangler i revisjonsloggen
Sjekk at ressursen står under [Hva som registreres](#hva-som-registreres), og at endringen ble gjort etter at revisjonslogging ble slått på. En endring OneUptime selv gjorde, registreres bare med **Lagre systemhendelser** slått på.

Når du hoster selv, beholdes en oppføring ClickHouse ikke kunne lagre, til en hovedadministrator prøver den på nytt: Den første siden i OneUptime-tilstand, i Admin Dashboard, sier hvor mange det er, og tilbyr å prøve dem på nytt. Se [Når oppføringer i revisjonsloggen ikke kunne lagres](/docs/self-hosted/architecture#når-oppføringer-i-revisjonsloggen-ikke-kunne-lagres).
:::

## Neste steg

:::cards
- [Eksport av revisjonslogg](/docs/configuration/audit-log-export): Send revisjonsloggen til din egen lagring eller ditt SIEM.
- [Brukere, team og tillatelser](/docs/permissions/index): Bestem hvem som kan lese revisjonsloggen.
- [Prosjektinnstillinger](/docs/configuration/project-settings): Prosjektets andre innstillinger.
- [Fakturering og bruk](/docs/configuration/billing): Endre prosjektets abonnement.
- [Enterprise Edition](/docs/self-hosted/enterprise): Revisjonslogger på en selvhostet installasjon.
:::

# Samsvar i Datasikkerhet

Datasikkerhet gir ni samsvarsrammeverk en score ut fra det skanningene fant. Hvert rammeverk dekker datalagrene reglene i det handler om – GDPR datalagrene som inneholder personopplysninger, PCI DSS datalagrene der det ble funnet kortdata, SOC 2 alle datalagre – og om hvert krav i det er oppfylt, avgjøres av kontrollene som er bevis for det. **Datasikkerhet → Samsvar** viser scoren for hvert rammeverk, hvor mange datalagre det dekker, og hvert krav med hvor mange åpne problemer som bryter det. Hver ressurs som inneholder datalagre – en Kubernetes-klynge, en Docker- eller Podman-vert, en database, en tjeneste eller en skyressurs – har en egen slik side, der det som ikke gjelder for den, kan slås av. En score er bevis til en revisjon, ikke et sertifikat: den sier hva OneUptime kan se av datalagrene den leser.

:::cards
- [Rammeverkene](#rammeverkene): De ni, og hvilke datalagre hvert av dem dekker.
- [Slik får et rammeverk sin score](#slik-får-et-rammeverk-sin-score): Krav som er oppfylt, ikke oppfylt eller ikke evaluert.
- [På siden til en ressurs](#på-siden-til-en-ressurs): Samsvaret for én klynge, vert, database, tjeneste eller skyressurs, og hva som er slått av for den.
- [Kravene og kontrollene deres](#kravene-og-kontrollene-deres): Hvert krav, og kontrollene som er bevis for det.
- [Behandlingsprotokoll](#behandlingsprotokoll): GDPR artikkel 30, skrevet ut fra datalagrene dine, med utkast fra OneUptime AI som du bekrefter.
- [Konsekvensvurderinger](#konsekvensvurderinger): En vurdering av personvernkonsekvenser for hvert datalager som trenger en.
- [Revisjonsbevis](#revisjonsbevis): Det en revisor leser under hvert krav, eksportert med protokollen og problemhistorikken din.
:::

## Rammeverkene

| Rammeverk | Fullt navn | Datalagre som omfattes |
| --- | --- | --- |
| GDPR | EUs personvernforordning | Datalagre som inneholder personopplysninger. |
| CCPA | California Consumer Privacy Act, slik den er endret av CPRA | Datalagre som inneholder personlig informasjon. |
| HIPAA | HIPAA Security Rule | Datalagre som inneholder helsedata. |
| PCI DSS | PCI DSS v4.0 | Datalagre der det ble funnet kortnumre. |
| SOC 2 | SOC 2 Trust Services Criteria | Alle datalagre. |
| ISO 27001 | ISO/IEC 27001:2022 | Alle datalagre. |
| NIST CSF | NIST Cybersecurity Framework 2.0 | Alle datalagre. |
| LGPD | Brasils generelle lov om personvern | Datalagre som inneholder personopplysninger om personer i Brasil. |
| DPDP | Indias Digital Personal Data Protection Act, 2023 | Datalagre som inneholder personopplysninger om personer i India. |

## Hvilke datalagre et rammeverk dekker

Hvilke rammeverk et datalager omfattes av, følger av dataene som er funnet i det, så det endres etter hvert som skanningene finner mer:

- **SOC 2, ISO 27001 og NIST CSF** er sikkerhetsrammeverk: de dekker alle datalagre, uansett hva de inneholder.
- **GDPR, CCPA, HIPAA og PCI DSS** dekker datalagrene som inneholder en datatype de beskytter. Personopplysninger tar inn GDPR og CCPA, helsedata i tillegg HIPAA, og kortnumre, sikkerhetskoder for kort og utløpsdatoer for kort PCI DSS. Et datalager som bare inneholder hemmeligheter eller forretningsdokumenter, omfattes av ingen av dem.
- **LGPD og DPDP** er lands egne lover: de dekker datalagrene som inneholder personopplysninger om personer i Brasil eller i India, lest ut fra datatyper som hører til det landet, for eksempel et brasiliansk CPF eller et indisk Aadhaar-nummer.

[Sensitive datatyper](/docs/data-security/data-types#innebygde-datatyper) lister opp hver datatype, med landet sitt.

## Slik får et rammeverk sin score

```mermaid title="Slik avgjøres ett krav"
flowchart TB
    start["Et krav i<br/>rammeverket"] --> evaluated{"Kan kontrollene vurdere<br/>noe datalager i omfanget?"}
    evaluated -->|"Nei"| none["Ikke evaluert"]
    evaluated -->|"Ja"| open{"Ligger et åpent problem fra<br/>kontrollene dets på et<br/>datalager i omfanget?"}
    open -->|"Ja"| failing["Ikke oppfylt"]
    open -->|"Nei"| passing["Oppfylt"]
```

- **Et krav er oppfylt** når ingen åpne problemer fra kontrollene som er knyttet til det, ligger på et datalager i rammeverkets omfang, og **ikke oppfylt** når ett gjør det.
- **Det er ikke evaluert** så lenge ingen datalagre i omfanget har fått konfigurasjonen lest eller innholdet skannet, eller ingen av kontrollene kan avgjøre noe for dem som har det. GDPR artikkel 5(1)(e), lagringsbegrensning, er ikke evaluert før en av tjenestene dine er sett bruke et datalager i omfanget.
- **To krav oppfylles av Datasikkerhet selv**: GDPR artikkel 30, protokoll over behandlingsaktiviteter, og ISO 27001 A.5.12, klassifisering av informasjon. De er oppfylt når hvert datalager i omfanget er lest eller skannet, og ikke oppfylt så lenge ett ikke er det.
- **Det er slått av** når hvert datalager i omfanget tilhører en ressurs som har slått av kravet (se [På siden til en ressurs](#på-siden-til-en-ressurs)).
- **Scoren** er andelen av rammeverkets evaluerte krav som er oppfylt, som en hel prosent: et krav som er slått av, teller verken for eller mot. Et rammeverk der ingenting er evaluert, har ingen score.

Bare åpne problemer teller. Et problem der risikoen er godtatt, eller som ikke er et problem, bryter ikke kravene sine, så en godtatt risiko er en beslutning revisjonen din kan se på problemet: hvem som godtok den, hvorfor og til når.

## På siden til en ressurs

Menyen til en ressurs får en **Sikkerhet**-del, som er lukket til du åpner den, så snart ressursen inneholder et datalager Datasikkerhet kjenner, i et prosjekt som bruker Datasikkerhet, og for den som kan lese datalagre:

| Ressurs | Datalagrene til den |
| --- | --- |
| Kubernetes-klynge | Databasene som kjører på den |
| Docker- eller Podman-vert | Databasene som kjører på den |
| Database | Selve databasen |
| Tjeneste | Telemetrien den sender: loggene, sporene og unntakene |
| Skyressurs | Ressursen selv: en bucket, en database eller et datavarehus |

- **Datasikkerhet** viser disse datalagrene, de mest risikable først, og de åpne problemene på dem. Hvert av dem åpnes i Datasikkerhet, der det behandles.
- **Samsvar** gir rammeverkene en score ut fra bare disse datalagrene. Rammeverkene som dataene deres bringer inn i omfanget, kommer først; de som er slått av, og de som ingen av datalagrene inneholder data for, ligger lukket nedenfor.

Hvert rammeverk har en bryter, **Gjelder her**, og det har hvert av kravene også. Slår du en av, holdes ressursens datalagre utenfor det rammeverket, eller utenfor det kravet, både på ressursens side og på **Datasikkerhet → Samsvar**, som viser hvor mange datalagre som er slått av på ressursene sine. Slår du den på igjen, kommer de med igjen. Hver bryter lagres med en gang, og hver endring tas vare på i prosjektets [Revisjonslogger](/docs/configuration/audit-logs).

Slår du en av, spør siden deretter under den: **Hvorfor gjelder dette ikke her?** En årsak er valgfri: skriv en kort årsak og velg **Lagre årsak**, eller **Ikke nå** for å la være. Fra da av står det hvem som slo den av og når, og årsaken, med **Legg til årsak** eller **Rediger årsak** for å skrive eller endre den senere. I likhet med bryteren tas årsaken vare på i revisjonsloggen.

**Datasikkerhet → Samsvar** viser det samme for hver ressurs. Et valgt rammeverk viser under **Slått av for hele rammeverket** ressursene som har slått av hele rammeverket, og hvert krav nevner under statusen sin ressursene som har slått av akkurat det kravet: hver lenket til sin egen samsvarsside, med hvem som slo det av, når og hvorfor. Sidens **Eksporter CSV** har dem i kolonnen `Turned Off On`, og **Eksporter JSON** i listen `turnedOff`.

Et datalager følger bryterne til én ressurs. En database som kjører på en Kubernetes-klynge, eller på en Docker- eller Podman-vert, følger bryterne til den klyngen eller verten: slå av et rammeverk for klyngen, så er det av for hver database på den. Databasens egen samsvarsside sier dette og lenker dit, med bryterne låst.

Sikkerhetsmedlem, Sikkerhetsadministrator, Prosjektadministrator og Prosjekteier kan slå rammeverk og krav av og på, slik de også kan justere en kontroll. Sikkerhetsleser ser hva som er slått av, og hvorfor.

## Kravene og kontrollene deres

### GDPR

| Krav | Hva det krever | Kontroller |
| --- | --- | --- |
| Art. 5(1)(c) | Dataminimering | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 5(1)(e) | Lagringsbegrensning | `stale-sensitive-data` |
| Art. 25 | Innebygd personvern og personvern som standard | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 28 | Databehandlere | `sensitive-data-to-ai` |
| Art. 30 | Protokoll over behandlingsaktiviteter | Oppfylt av Datasikkerhet selv |
| Art. 32 | Sikkerhet ved behandlingen | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `encryption-in-transit-not-enforced`, `weak-tls`, `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable`, `access-not-logged`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `unused-access`, `secrets-stored`, `plaintext-passwords`, `secrets-in-telemetry` |
| Art. 44-49 | Overføringer til tredjeland | `residency-violation` |

### CCPA

| Krav | Hva det krever | Kontroller |
| --- | --- | --- |
| 1798.100(c) | Innsamling begrenset til det som er nødvendig | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| 1798.150 | Rimelige sikkerhetsprosedyrer | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |

### HIPAA

| Krav | Hva det krever | Kontroller |
| --- | --- | --- |
| 164.308(a)(4) | Styring av tilgang til informasjon | `unused-access` |
| 164.308(a)(7) | Beredskapsplan | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| 164.312(a)(1) | Tilgangskontroll | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| 164.312(a)(2)(iv) | Kryptering og dekryptering | `not-encrypted-at-rest`, `no-customer-managed-key` |
| 164.312(b) | Revisjonskontroller | `access-not-logged` |
| 164.312(e)(1) | Overføringssikkerhet | `encryption-in-transit-not-enforced`, `weak-tls` |

### PCI DSS

| Krav | Hva det krever | Kontroller |
| --- | --- | --- |
| 3.3.1 | Sensitive autentiseringsdata beholdes ikke etter autorisering | `card-security-codes-stored` |
| 3.4.1 | Kortnumre maskeres når de vises | `card-numbers-readable`, `sensitive-data-in-telemetry` |
| 3.5.1 | Kortnumre er uleselige overalt der de lagres | `not-encrypted-at-rest`, `no-customer-managed-key`, `card-numbers-readable` |
| 4.2.1 | Sterk kryptografi beskytter kortdata under overføring | `encryption-in-transit-not-enforced`, `weak-tls` |
| 7.2 | Tilgang defineres og tildeles etter behov | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| 7.2.4 | Kontoer og tilgangen deres gjennomgås | `unused-access` |
| 8.3.2 | Autentiseringsfaktorer er uleselige når de lagres | `plaintext-passwords` |
| 10.2 | Revisjonslogger registrerer tilgang til kortdata | `access-not-logged` |

### SOC 2

| Krav | Hva det krever | Kontroller |
| --- | --- | --- |
| A1.2 | Sikkerhetskopiering og gjenoppretting | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| CC6.1 | Logisk tilgangssikkerhet | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `secrets-stored`, `plaintext-passwords`, `secrets-in-telemetry` |
| CC6.2 | Tilgang fjernes når den ikke lenger trengs | `unused-access` |
| CC6.7 | Overføring av informasjon | `encryption-in-transit-not-enforced`, `weak-tls` |
| CC7.2 | Overvåking av systemkomponenter | `access-not-logged` |

### ISO 27001

| Krav | Hva det krever | Kontroller |
| --- | --- | --- |
| A.5.9 | Fortegnelse over informasjon og andre tilknyttede aktiva | `no-owner` |
| A.5.12 | Klassifisering av informasjon | Oppfylt av Datasikkerhet selv |
| A.5.15 | Tilgangskontroll | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| A.5.18 | Tilgangsrettigheter | `unused-access` |
| A.5.34 | Personvern og beskyttelse av PII | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| A.8.11 | Datamaskering | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| A.8.12 | Forebygging av datalekkasje | `secrets-stored`, `secrets-in-telemetry` |
| A.8.13 | Sikkerhetskopiering av informasjon | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| A.8.15 | Logging | `access-not-logged` |
| A.8.24 | Bruk av kryptografi | `not-encrypted-at-rest`, `no-customer-managed-key`, `encryption-in-transit-not-enforced`, `weak-tls`, `plaintext-passwords` |

### NIST CSF

| Krav | Hva det krever | Kontroller |
| --- | --- | --- |
| ID.AM-07 | Oversikter over data og metadata vedlikeholdes | `no-owner` |
| PR.AA-05 | Tilgangstillatelser forvaltes | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `shared-key-access`, `object-acls-enabled`, `many-readers`, `unused-access` |
| PR.DS-01 | Data i ro er beskyttet | `not-encrypted-at-rest`, `no-customer-managed-key`, `secrets-stored`, `secrets-in-telemetry` |
| PR.DS-02 | Data under overføring er beskyttet | `encryption-in-transit-not-enforced`, `weak-tls` |
| PR.DS-11 | Sikkerhetskopier av data tas vare på og testes | `no-backups`, `no-point-in-time-recovery`, `deletion-protection-off`, `deleted-data-not-recoverable` |
| DE.CM-09 | Data og bruken av dem overvåkes | `access-not-logged` |

### LGPD

| Krav | Hva det krever | Kontroller |
| --- | --- | --- |
| Art. 6 | Nødvendighet og formålsbegrensning | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Art. 33 | Internasjonal overføring av data | `residency-violation` |
| Art. 46 | Sikkerhetstiltak | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers` |

### DPDP

| Krav | Hva det krever | Kontroller |
| --- | --- | --- |
| Sec. 8(5) | Rimelige sikkerhetstiltak | `public-read`, `public-write`, `public-access-not-blocked`, `internet-reachable`, `open-to-all-addresses`, `snapshot-public`, `snapshot-shared-externally`, `shared-with-external-accounts`, `readable-without-credentials`, `not-encrypted-at-rest`, `no-customer-managed-key`, `shared-key-access`, `object-acls-enabled`, `many-readers` |
| Sec. 8(7) | Sletting når formålet er oppfylt | `production-data-in-non-production`, `stale-sensitive-data`, `new-personal-data-column`, `sensitive-data-in-telemetry`, `sensitive-data-to-ai`, `sensitive-data-in-ai-store` |
| Sec. 16 | Overføring utenfor India | `residency-violation` |

## Behandlingsprotokoll

GDPR artikkel 30 krever at du fører en protokoll over behandlingsaktivitetene dine. Datasikkerhet skriver den delen av den som handler om hvor personopplysninger oppbevares: én rad for hvert datalager som inneholder personopplysninger. Den er kortet **Behandlingsprotokoll** nederst på **Datasikkerhet → Samsvar**, med **Eksporter CSV** og **Eksporter JSON**.

| Kolonne | Hvor den kommer fra |
| --- | --- |
| Datalager, type, leverandør og region | Discovery |
| Miljø | Taggene eller navnet til datalageret, eller det du angir |
| Sensitivitet, kategorier og datatyper | Det skanningene fant, eller sensitiviteten du angir |
| Eiere | Eierne av datalageret, personer og medlemmene av teamene |
| Formål | Det du skriver eller bekrefter i **Formål** for datalageret: hvorfor det inneholder personopplysninger. OneUptime fyller det ut for datalagrene det oppbevarer for sikkerheten din |
| Oppbevaring | Det du skriver eller bekrefter i **Oppbevaring** for datalageret: hvor lenge data oppbevares i det. OneUptime fyller det ut for datalagrene det oppbevarer for sikkerheten din, og for telemetrien til en tjeneste ut fra prosjektets oppbevaring av telemetri |
| Hvem kan lese | Hvem som kan lese et datalager OneUptime oppbevarer for sikkerheten din |
| Rammeverk | Rammeverkene datatypene bringer inn i omfanget |
| Oppgitt av | OneUptime, for datalagrene det oppbevarer for sikkerheten din |
| Rettslig grunnlag | Det du skriver eller bekrefter: datalagerets rettslige grunnlag etter GDPR artikkel 6, ett av samtykke, avtale, rettslig forpliktelse, vitale interesser, oppgave i allmennhetens interesse og berettigede interesser. Berettigede interesser for datalagrene OneUptime oppbevarer for sikkerheten din |
| Registrerte | Det du skriver eller bekrefter: hvem dataene i datalageret gjelder, for eksempel kunder, brukere, ansatte eller pasienter |
| Mottakere | Utledet fra dataflytene til datalageret: de eksterne vertene og AI-leverandørene dataene sendes til, og datalagrene som har en kopi av dem |
| Overføringer | Utledet fra regionen til datalageret, regionene skyen kopierer det til og regionene til kopiene, holdt opp mot landene de registrerte er i: hver overføring ut av disse landene, eller hvorfor den ikke er kjent |
| Konsekvensvurdering | Om datalageret trenger en vurdering av personvernkonsekvenser, og hvor den står: ikke nødvendig, påkrevd, utkast eller redigert |
| Venter på gjennomgang | Feltene der et utkast venter på en person. Et utkast er aldri i protokollen, heller ikke i eksportene, før noen bekrefter det |

For et datalager Datasikkerhet har funnet, kan ingen skanning vite hvorfor det inneholder personopplysninger, hvor lenge, på hvilket grunnlag eller hvem det gjelder: skriv det under **Innstillinger** for datalageret, eller bekreft utkastene fra OneUptime AI. Protokollen og scorene er også tilgjengelige fra API-et til Datasikkerhet, på `/data-security/record-of-processing`, `/data-security/compliance` og, for én ressurs, `/data-security/resource-compliance`, for alle som kan lese datalagre (se [Integrasjoner for Datasikkerhet](/docs/data-security/integrations#api-terraform-og-mcp)).

### Utkastene fra OneUptime AI

OneUptime AI skriver utkast til **Formål**, **Oppbevaring**, **Rettslig grunnlag** og **Registrerte** for et datalager ut fra det Datasikkerhet vet om det: datatypene som er funnet, navnet, taggene og beskrivelsen, tjenestene som bruker det og hva teamene deres har skrevet at de er til for, hvor dataene sendes, og hvor de oppbevares. Den ser aldri en verdi fra dataene dine (se [OneUptime AI i Datasikkerhet](/docs/data-security/ai)).

- **Et utkast er merket Utkast** og sier hvorfor, med faktaene det bygger på, ett klikk unna. Det er ikke i protokollen før du trykker på **Bekreft**, eller bruker **Rediger** til å skrive det om med dine egne ord.
- **Ordene dine blir aldri overskrevet av et utkast.** Et felt du har skrevet, får aldri et nytt utkast. Et utkast du har bekreftet, får et nytt utkast bare når et faktum det bygger på endres, og da blir det foreslått, ikke tatt i bruk: merket **Endring foreslått**, med hva som er endret, **Bruk nytt utkast** og **Behold gjeldende**.
- **Gå gjennom utkast**, på kortet **Behandlingsprotokoll**, går gjennom datalagrene der utkast venter på deg, ett om gangen. **Innstillinger** for et datalager har de samme feltene, med **Skriv utkast med OneUptime AI** for de tomme.
- **På egen hånd** skriver OneUptime AI utkast til de tomme feltene i de mest risikable datalagrene én gang om dagen, mens **Jobb med nye problemer** er slått på under **Datasikkerhet → KI**, slik AI-reglene dine tillater.

Oppbevaringen av telemetrien til en tjeneste, mottakerne og overføringene utledes av vanlig kode og får aldri utkast. Utkastene er et utgangspunkt, ikke juridisk rådgivning: få dem kontrollert av den som har ansvaret for samsvaret deres.

### Datalagre OneUptime oppbevarer for sikkerheten din

Fire datalagre inneholder IP-adresser og brukernavn med vilje, for å beskytte nettverket ditt: **Sikkerhetshendelser**, **Network Flows**, **Sikkerhetsadressehvelv** og **Sikkerhetsbrukerhvelv**. Protokollen viser hvert av dem prosjektet ditt har. OneUptime oppgir dem i stedet for å finne dem: hva de inneholder, er kjent fra starten, så ingen skanning leser dem, ingen kontroll gjelder for dem, og at de inneholder disse adressene og navnene, er aldri et problem, for det er det de er til for. De viser **Oppgitt av OneUptime** under **Datalagre**, og **Oversikt** og scorene for rammeverkene utelater dem.

| Datalager | Hva det inneholder | Oppbevaring | Hvem kan lese det |
| --- | --- | --- | --- |
| Sikkerhetshendelser | IP-adressene, brukernavnene og e-postadressene til den som handlet og det som ble berørt | Prosjektets [oppbevaring av telemetri](/docs/telemetry/data-retention), lest hver gang protokollen leses, så en endring gjelder med en gang | Prosjekteiere, Prosjektadministratorer, Sikkerhetsadministratorer, Sikkerhetsmedlemmer, Sikkerhetslesere og alle med Read Security Event |
| Network Flows | IP-adressene til dem som kommuniserte med hverandre | 30 dager etter at en flyt kommer inn | Alle som kan lese nettverksenheter |
| Sikkerhetsadressehvelv | IP-adressen bak hvert token en IP-adresseregel som hasher, la igjen i loggene og trasene [Sikkerhetshendelser](/docs/telemetry/security-events) leser | 30 dager etter at en adresse sist ble sett | Bare skanningene i Sikkerhetshendelser, inne i OneUptime: ingen person, side, eksport, API eller AI-verktøy |
| Sikkerhetsbrukerhvelv | Brukeren bak hvert token en regel som hasher, la igjen der [Sikkerhetshendelser](/docs/telemetry/security-events) leser en bruker i loggene og trasene | 30 dager etter at en bruker sist ble sett | Bare skanningene i Sikkerhetshendelser, inne i OneUptime: ingen person, side, eksport, API eller AI-verktøy |

Formålet med hvert av dem er «Nettverks- og informasjonssikkerhet (GDPR fortalepunkt 49)». For å skrive ditt eget formål eller din egen oppbevaring, bruk **Rediger protokoll** under **Innstillinger** for datalageret: et felt som står tomt, beholder OneUptimes.

Et datalager vises så lenge prosjektet ditt oppbevarer dataene: adressehvelvet så lenge en aktivert IP-adresseregel hasher logger eller traser Sikkerhetshendelser leser, brukerhvelvet så lenge en aktivert regel med et hvilket som helst annet mønster gjør det, hvert i 31 dager etter (se [Rens sensitive data](/docs/telemetry/drop-filters-and-scrub-rules#rens-sensitive-data)). Når dataene er borte, arkiveres datalageret, og det kommer tilbake med formålet og oppbevaringen din hvis dataene gjør det.

For å slette én person fra «Sikkerhetsbrukerhvelv», og fra hendelsene og sakene som nevner dem gjennom det, send inn en sletteforespørsel: se [Slett en person](/docs/telemetry/security-events#slett-en-person).

## Konsekvensvurderinger

GDPR artikkel 35 krever en vurdering av personvernkonsekvenser før behandling som sannsynligvis innebærer høy risiko. Datasikkerhet sier hvilke datalagre som trenger en: et datalager som inneholder særlige kategorier av personopplysninger, for eksempel helseopplysninger, data om mange personer (omtrent 100 000 poster eller flere), eller data som forlater landene til de registrerte.

**Konsekvensvurdering** for et datalager, i menyen under **Innstillinger**, sier hvorfor datalageret trenger en, eller at det ikke gjør det. **Skriv utkast til vurderingen** ber OneUptime AI om de fire delene artikkel 35(7) krever, ut fra protokollen for datalageret, de åpne problemene og de som er rettet nylig, hvor eksponert det er, hvor mange som kan nå det, og krypteringen:

| Del | Artikkel |
| --- | --- |
| Behandlingen og formålene med den | Art. 35(7)(a) |
| Nødvendighet og forholdsmessighet | Art. 35(7)(b) |
| Risikoer for de registrerte | Art. 35(7)(c) |
| Tiltak for å håndtere risikoene | Art. 35(7)(d) |

Hver del sier hvem som skrev den og når, med faktaene en del med utkast bygger på. **Rediger** gjør en del til din, og den får aldri et nytt utkast; **Skriv nytt utkast** skriver bare utkast til delene ingen har redigert. En del som ble skrevet ut fra fakta som siden er endret, sier fra om det. **Eksporter PDF** og **Eksporter Markdown** laster ned vurderingen.

## Revisjonsbevis

**Revisjonsbevis**, for rammeverket du velger på **Datasikkerhet → Samsvar**, er det en revisor leser under hvert av kravene, over de siste 30, 90, 180 eller 365 dagene:

- datalagrene i omfanget til kravet, og hvordan kontrollene står;
- problemene fra kontrollene som ble åpnet og rettet i perioden, og hvor raskt de ble rettet;
- risikoene som er godtatt under kravet, med begrunnelser og utløp;
- ressursene som har slått det av, og hvorfor.

**Skriv utkast til revisjonsbeviset** ber OneUptime AI om et avsnitt under hvert krav, holdt til disse faktaene; **Rediger** gjør et avsnitt til ditt, og det får aldri et nytt utkast. Et krav uten avsnitt viser beviset sitt slik det er. **Eksporter PDF** og **Eksporter Markdown** laster ned revisjonsbeviset med to vedlegg: behandlingsprotokollen for datalagrene i omfanget, og problemhistorikken det viser til.

## Neste steg

:::cards
- [Kontroller og problemer i Datasikkerhet](/docs/data-security/checks-and-issues): Kontrollene bak hvert krav, og hvordan du retter dem.
- [Dataflyter, tilgang og residens](/docs/data-security/flows-access-residency): Residensregler, for overføringer etter GDPR, LGPD og DPDP.
- [Sensitive datatyper](/docs/data-security/data-types): Datatypene som bringer et datalager inn i omfanget til et rammeverk.
:::

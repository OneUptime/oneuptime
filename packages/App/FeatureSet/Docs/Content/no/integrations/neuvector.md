# NeuVector

Motta kjøretidsvarsler for containere og CVE-skannerapporter fra [NeuVector](https://open-docs.neuvector.com/) (SUSE Security) i Sikkerhetshendelser i OneUptime etter hvert som de skjer, koble funn til Kubernetes-klyngene og -nodene du overvåker, og sett kompromitterte containere i karantene fra Sikkerhetsplaybooks. JSON-webhooken til NeuVector sender hendelser utgående over HTTPS til en NeuVector-tilkobling med HTTP Basic Auth, så ingenting polles og kontrolleren din trenger aldri innkommende internettilgang med mindre du slår på containerkarantene.

:::cards
- [Sett opp tilkoblingen](#sett-opp-tilkoblingen): Opprett en NeuVector-tilkobling, konfigurer JSON-webhooken og knytt til Response Rules.
- [Hva som mottas](#hva-som-mottas): Hvordan trusler, hendelser, brudd, CVE-rapporter og samsvarsfunn fra NeuVector tilordnes OCSF-hendelser og Entitetsrisiko.
- [Sett containere i karantene med playbooks](#sett-containere-i-karantene-med-playbooks): Isoler kompromitterte containere og Kubernetes-poder med godkjenning, Beskyttede entiteter og frigivelse med ett klikk.
- [Feilsøking](#feilsøking): Hva hver feil betyr og hvordan du løser den.
:::

## Slik fungerer det

```mermaid title="Fra en NeuVector-hendelse til en sikkerhetssak og karantene"
flowchart TB
    nv["NeuVector utløser<br/>varsel eller CVE-rapport"] --> rule["En Response Rule fyrer<br/>oneuptime-webhooken"]
    rule --> ingest["POST til OneUptime<br/>med Basic Auth"]
    ingest --> event["Lagres som OCSF,<br/>koblet til klyngen"]
    event --> play["Åpner en sak eller<br/>øker Entitetsrisiko"]
```

Response Rules i NeuVector sender matchende sikkerhetshendelser og CVE-skannerapporter via en JSON-webhook til inntaket for Sikkerhetshendelser i OneUptime (`/security-events/v1/ingest?connection=<id>&format=neuvector`). Fordi NeuVector-webhooks autentiserer med HTTP Basic Auth i stedet for egendefinerte headere, godtar OneUptime brukernavnet `oneuptime` med serverens telemetri-inntaksnøkkel som passord, slik at hemmeligheten holdes utenfor URL-en.

- Kjøretidstrusler, hendelser, brudd på nettverkspolicyer og avviste admission control-hendelser lagres som [OCSF](https://schema.ocsf.io/) Detection Finding-hendelser (klasse `2004`) og åpner saker fra tilkoblingens nivå for **Åpne saker fra**.
- CVE-skannerapporter (`Container.Scan.Report`, `Host.Scan.Report`, `Registry.Scan.Report`, `Platform.Scan.Report`) lagres som Vulnerability Finding-hendelser (klasse `2002`). De åpner ikke en støyende sak for hver skanning; i stedet legger de til risikopoeng én gang per rapporttype på den berørte nodens **Entitetsrisiko**, slik at alvorlige CVE-er kombineres med kjøretidsvarsler og åpner en sak når risikoen passerer terskelen din.
- Samsvarsbrudd lagres som Compliance Finding-hendelser (klasse `2003`) og mates inn i **Entitetsrisiko** på samme måte.
- `Container.Quarantined`- og `Container.Unquarantined`-hendelser lagres som Informational-hendelser og åpner aldri saker, noe som forhindrer tilbakekoblingssløyfer når OneUptime setter en arbeidsbelastning i karantene.

## Før du begynner

- I OneUptime rollen Prosjekteier, Prosjektadministrator eller Sikkerhetsadministrator. Sikkerhetsmedlem og Sikkerhetsleser kan se tilkoblinger, men ikke endre dem.
- NeuVector 5.x (skrevet mot NeuVector v5.7.0) med tilgang til `Settings > Configuration > Webhooks` og `Policy > Response Rules`.
- Utgående HTTPS fra NeuVector-kontrolleren til OneUptime-installasjonen din.
- For også å sette containere i karantene fra playbooks: OneUptime må kunne nå REST-API-et til NeuVector-kontrolleren (vanligvis port `10443`), og en NeuVector-API-nøkkel (eller brukerkonto) med tillatelse til å se og sette arbeidsbelastninger i karantene.

## Sett opp tilkoblingen

:::steps
### Legg til tilkoblingen i OneUptime

Åpne **Produkter → Sikkerhetshendelser → Tilkoblinger** (`/dashboard/{projectId}/security-events/connections`), klikk på **Legg til tilkobling**, velg **NeuVector**, og klikk på **Neste**. For bare å motta varsler og CVE-rapporter lar du alle kontrollerinnstillingene stå tomme; for å aktivere containerkarantene fyller du ut kontrollerinnstillingene nedenfor.

### Test den før du lagrer

Klikk på **Test disse innstillingene** under **Test før du lagrer**. Uten en Kontroller-URL angitt bekrefter testen kun push-modus uten å sende utgående forespørsler. Med en Kontroller-URL angitt sjekker OneUptime tilkobling, TLS-verifisering, autentisering og lesetilgang til arbeidsbelastninger. Klikk på **Neste**, gi tilkoblingen et **Navn** i trinnet **Varsler**, velg **Åpne saker fra**, og lagre.

### Legg til JSON-webhooken i NeuVector

Når tilkoblingen lagres, åpnes **Send varsler** (som du kan åpne igjen fra raden til tilkoblingen). Velg en server-inntaksnøkkel, åpne deretter `Settings > Configuration > Webhooks` i NeuVector-konsollen, klikk på `Add`, slå på `Use Basic Auth`, og fyll inn:

| NeuVector-felt | Verdi |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | Serverens telemetri-inntaksnøkkel i OneUptime |

### Knytt til Response Rules

Åpne `Policy > Response Rules` og legg til regler der `Actions` inkluderer `webhook` som peker til `oneuptime`:

- `Security Event`-regel: treffer kjøretidstrusler, prosess-/fil-/rettighetshendelser og brudd på nettverkspolicyer.
- `CVE Report`-regel (valgfritt): videresender sårbarhetsskannerapporter for containere, verter, registre og plattformer.

Så snart en matchende hendelse utløses, viser **Send varsler** ankomsttidspunktet og lenker direkte til **Vis varsler**.
:::

| Innstilling | Hva du skal skrive inn |
| --- | --- |
| **Kontroller-URL** | Bare for å sette containere i karantene: hvor OneUptime når NeuVector-kontrollerens REST-API over `https` (vanligvis port `10443`), for eksempel `https://neuvector-controller.example.com:10443`. |
| **Brukernavn** | Under **Flere felt**, valgfritt: kun ved pålogging med en NeuVector-brukerkonto i stedet for en API-nøkkel. Krever en rolle som har tillatelse til å sette arbeidsbelastninger i karantene. |
| **API-nøkkel** | Bare for å sette containere i karantene: en NeuVector-API-nøkkel i formatet `name:secret` med tillatelse til å se og sette arbeidsbelastninger i karantene. Anbefales fremfor brukernavn og passord; kryptert i ro og returneres aldri av API-et. |
| **Passord** | Under **Flere felt**, valgfritt: passordet for NeuVector-brukerkontoen over når du ikke bruker en API-nøkkel. Kryptert i ro og returneres aldri av API-et. |
| **CA-sertifikat** | Under **Flere felt**, valgfritt: sertifikatet til klynge-CA-en eller den private CA-en din i PEM-format når den signerte kontrollerens sertifikat. OneUptime verifiserer kontrollerens TLS-sertifikat mot det og hopper aldri over TLS-verifisering. |

## Hva som mottas

Hver NeuVector-hendelse lagres med leverandør og produkt `NeuVector` og tilordnes OCSF:

| NeuVector-nyttelast | OCSF-klasse | Åpner saker | Mater Entitetsrisiko |
| --- | --- | --- | --- |
| Trusler (`threat_id`, IPS/WAF/DLP) | Detection Finding (`2004`) | Fra **Åpne saker fra** | Ja |
| Kjøretidshendelser (prosess, rettigheter, fil, tunnel, pakke) | Detection Finding (`2004`) | Fra **Åpne saker fra** | Ja |
| Brudd på nettverkspolicyer (`policy_action`) | Detection Finding (`2004`) | Fra **Åpne saker fra** | Ja |
| Admission Control (`Denied`, `Violation`) | Detection Finding (`2004`) | Fra **Åpne saker fra** | Ja |
| CVE-skannerapporter (`*.Scan.Report`) | Vulnerability Finding (`2002`) | Via terskel for Entitetsrisiko | Ja (én gang per rapporttype) |
| Samsvarsbrudd (`Compliance.*.Violation`, CIS) | Compliance Finding (`2003`) | Via terskel for Entitetsrisiko | Ja (én gang per kontrolltype) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding (`2004`, Informational) | Aldri | Nei |
| `Exposure.Report` (hvis videresendt via JSON-syslog) | Network Activity (`4001`, Informational) | Aldri | Nei |

Hver hendelse kobles tilbake til infrastrukturen OneUptime allerede overvåker:

- `host_name` fyller ut **Kildevert** og **Målvert**, og lenker direkte til OneUptimes **Verter**, **Kubernetes-noder** og **Entitetsrisiko**.
- `cluster_name` lagres i observables og `k8s.cluster.name`, og kobles til **Kubernetes-klynge** og enhver **Hendelse** som påvirker den.
- Container- og pod-arbeidsbelastninger legges ved som **Container**-entiteter formatert som `<namespace>/<workload_name>` (eller `<workload_name>` for frittstående containere), slik at saker grupperes per kompromittert pod i stedet for å slå sammen urelaterte poder på samme node.
- Kritiske og høye CVE-ID-er fra skannerapporter lagres i `neuvector.cve.*`-attributter og observables, slik at du kan søke etter enhver CVE på tvers av klynger.

## Sett containere i karantene med playbooks

Når NeuVector-tilkoblingen din har en **Kontroller-URL** og legitimasjon konfigurert, kan Sikkerhetsplaybooks isolere og frigi kompromitterte containere:

- **Sett containeren i karantene i NeuVector** — finner sakens **Container**-entitet i NeuVector og kaller `PATCH /v1/workload/{id}` med `{"config": {"quarantine": true}}`, som blokkerer all nettverkstrafikk til og fra den poden. Fordi det er en inngripende handling, venter den på godkjenning som standard.
- **Frigi containeren i NeuVector** — opphever karantenen (`{"config": {"quarantine": false}}`), også tilgjengelig som en ettklikks **Frigi**-angrehandling direkte på playbook-kjøringen.

Viktig sikkerhetsatferd:

- **Bare containere og poder:** NeuVectors REST-API setter container- og pod-arbeidsbelastninger i karantene, ikke Kubernetes-arbeidernoder eller Linux-verter. Rene vertsvarsler sendes aldri til NeuVector-karantene.
- **Oppslag av pod-container:** I Kubernetes godtar NeuVector bare karantene på pod-containeren (`share_ns_with` tom). Hvis en container-ID peker til en underordnet applikasjonscontainer, følger OneUptime automatisk `share_ns_with` for å sette pod-containeren i karantene.
- **Beskyttelse mot tvetydighet:** Hvis et enkelt containernavn uten navnerom samsvarer med flere kjørende poder på tvers av navnerom, nekter OneUptime å gjette og lar trinnet mislykkes tydelig i stedet for å sette feil pod i karantene.
- **Beskyttede entiteter:** Legg til kritiske navnerom eller arbeidsbelastninger under **Sikkerhetshendelser → Beskyttede entiteter** med typen **Container** (for eksempel `kube-system/*` eller `neuvector/*`) slik at playbooks aldri setter dem i karantene.

## Feilsøking

| Symptom | Årsak og løsning |
| --- | --- |
| Webhook returnerer HTTP `401` | Sjekk at `Use Basic Auth` er aktivert i NeuVector med brukernavnet `oneuptime` og en aktiv server-telemetri-inntaksnøkkel som passord. |
| Webhook returnerer HTTP `400` | Bekreft at URL-en inneholder `?connection=<id>&format=neuvector` kopiert fra **Send varsler**, og at NeuVector-webhookens `Type` er satt til `JSON`. |
| Kontrollertesten mislykkes med feil om uklarert sertifikat | NeuVector-kontrollere bruker ofte et selvsignert sertifikat eller et klynge-CA-sertifikat på port `10443`. Lim inn det signerende CA-sertifikatet (PEM) under **Flere felt → CA-sertifikat**. |
| Karantene returnerer HTTP `401` eller `403` | Bekreft at **API-nøkkel** er formatert som `name:secret`, ikke har utløpt, og tilhører en NeuVector-rolle med tillatelse til å se og sette arbeidsbelastninger i karantene. |
| Karantene melder at arbeidsbelastningen ikke kan settes i karantene | Poder med vertsnettverk (`hostNetwork: true`) og NeuVectors egne systemcontainere har `cap_quarantine: false` i NeuVector og kan ikke settes i karantene. |

:::details NeuVector sender varslene sine, men ingen lagres
OneUptime lagrer det NeuVector sender, innenfor forespørselen som bringer det, enten det kjører bakgrunnsworkere eller ikke: ingenting lagres senere. Når et varsel ikke kan lagres, svarer OneUptime `503` med `Retry-After`, og **Test tilkoblingen** viser en kontroll **Security event storage** som har mislyktes. På en selvdriftet installasjon kontrollerer du at ClickHouse kjører, og at appen kan nå den.
:::

## Neste trinn

:::cards
- [Sikkerhetshendelser](/docs/telemetry/security-events): Søk, korreler og varsle på det NeuVector sender.
- [Sikkerhetssaker](/docs/telemetry/security-cases): Arbeid med sakene NeuVectors deteksjoner åpner, og sett containere i karantene fra playbooks.
- [Oversikt over integrasjoner](/docs/integrations/index): De andre verktøyene du kan koble til.
:::

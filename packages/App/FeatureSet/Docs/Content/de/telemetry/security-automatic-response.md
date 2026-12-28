# Automatische Reaktion

Richtlinien der automatischen Reaktion belegen eine angreifende Adresse mit einer Challenge oder sperren sie, sobald die Erkennung erfolgt, noch bevor jemand den Fall sichtet: Scanner, die Ihre App abtasten, und Bots, die ein Passwort nach dem anderen ausprobieren, werden innerhalb weniger Minuten nach ihrer ersten Anfrage abgewiesen. Jedes Projekt bringt drei vorgefertigte Richtlinien mit, jede aus, bis Sie sie einschalten, und jede beginnt mit einem einwöchigen Testlauf, der nur aufzeichnet, was sie getan hätte. Leitplanken machen eine Richtlinie sicher genug, um sie eingeschaltet zu lassen: Sie berührt nie Ihre eigenen Adressen oder eine, die Ihre angemeldeten Benutzer verwenden, und sie hört auf und alarmiert einen Menschen, wenn ein Angriff größer ist, als sie allein bewältigen sollte.

:::cards
- [Eine Richtlinie einschalten](#eine-richtlinie-einschalten): Zuerst eine Woche Testlauf, dann ein Klick.
- [Die Leitplanken](#die-leitplanken): Was eine Richtlinie nie tut, und wann sie aufhört.
- [Zeit bis zur Sperre](#zeit-bis-zur-sperre): Wie schnell jede Richtlinie sperrt, auf ihrer Karte und im Fall.
- [Ihre eigene Richtlinie](#ihre-eigene-richtlinie): Reagieren Sie auf die Techniken, Regeln oder Threat Intel Ihrer Wahl.
:::

## So funktioniert es

```mermaid title="Von einer Erkennung zur Sperre an Ihrem Edge"
flowchart TB
    events["Ereignisse von Ihrer<br/>App und Ihrem Edge"] --> rule["Eine Echtzeit-<br/>Erkennungsregel"]
    rule --> detection["Eine Erkennung<br/>in einem Fall"]
    detection --> policy["Eine Richtlinie der<br/>automatischen Reaktion"]
    policy --> guardrails{"Die Leitplanken"}
    guardrails -->|"geschützt oder von<br/>angemeldetem Benutzer"| spared["In Ruhe gelassen,<br/>und der Fall sagt warum"]
    guardrails -->|"keine greift"| block["Eine Sperre auf Ihrer<br/>Sperrliste, für 1 Stunde"]
    block --> edge["Cloudflare, AWS WAF<br/>oder Firewall-Feed"]
    edge --> timeline["Der Fall sagt, was<br/>gesperrt wurde, wo<br/>und wie schnell"]
```

Eine Richtlinie reagiert auf eine Erkennung, sobald sie in ihrem Fall erfasst wird, wenige Sekunden nachdem die Regel auslöst. Ihre Sperre kommt auf Ihre [Sperrliste](/docs/telemetry/security-cases#sperrliste), so wie der Playbook-Schritt **Adresse sperren**, mit dem Namen der Richtlinie als Urheber: Die Ziele, die Ihre Sperrliste durchsetzen, halten sie, sie erscheint in der Zeitachse des Falls und im Audit-Log, und sie läuft von selbst ab. Sie braucht keine Genehmigung: Wer die Richtlinie eingeschaltet hat, hat ihre Sperren genehmigt. Eine Entscheidung, die in dem Moment nicht getroffen werden kann, weil die Datenbank nicht antwortet oder der Server neu startet, wird etwa 40 Minuten lang erneut versucht. Gelingt sie auch dann nicht, sagt es der Fall, und ein Mensch entscheidet über die Adresse.

## Bevor Sie beginnen

- Ein Ziel, das Ihre Sperrliste durchsetzt: Cloudflare, AWS WAF oder eine Firewall oder ein Proxy, der einen [Sperrlisten-Feed](/docs/telemetry/blocklist-feeds) liest. Solange nichts sie durchsetzt, sagt die Seite das, und die Sperren einer Richtlinie greifen nirgends.
- Die Ereignisse, die die Regeln einer Richtlinie lesen: die Zugriffsprotokolle oder Traces Ihrer App oder die Ereignisse Ihres Edge, etwa die Firewall-Ereignisse von Cloudflare, und Ihre Anmeldungen. Siehe [Sicherheitsereignisse](/docs/telemetry/security-events).
- Eine Rolle, die eine Richtlinie einschalten darf: Sicherheits-Administrator, Projektadministrator oder Projektinhaber. Sicherheits-Mitglied und Sicherheits-Betrachter sehen die Richtlinien und was sie getan haben. Siehe [Rollen](/docs/permissions/reference#rollen).

## Die vorgefertigten Richtlinien

| Richtlinie | Reagiert auf | Tut | Erste Sperre |
| --- | --- | --- | --- |
| **Scanner** | Web-Scans und Angriffsversuche (ATT&CK T1595, T1190): SQL-Injection-, Path-Traversal- und Log4Shell-Versuche, Scans nach sensiblen Dateien wie `/.env`, `/.git/config` und `/wp-admin` sowie viele Treffer verwalteter Cloudflare-Regeln von einer Adresse, solange jede Anfrage der Adresse abgewiesen wurde | Challenge | 1 Stunde |
| **Passwortraten** | Brute Force und Password Spraying (ATT&CK T1110): fehlgeschlagene Anmeldungen von einer Adresse und fehlgeschlagene Anmeldungen und dann ein Erfolg von derselben Adresse | Sperren | 1 Stunde |
| **Bekannt bösartige Adressen** | Jede Erkennung zu einer Adresse, die Ihre [Threat Intel](/docs/telemetry/threat-intelligence) auflistet | Sperren | 24 Stunden |

Menschen bestehen eine Challenge, Skripte und Bots nicht. Scanner belegt eine Adresse nur mit einer Challenge, solange keine ihrer Anfragen Ihre App erreicht hat: Eine Adresse, deren Anfragen durchkamen, ist ein Fall für einen Menschen.

Bei Scans nach sensiblen Dateien zählen nur Anfragen, die Ihre Website abgelehnt hat oder die etwas verlangen, das sie nicht hat, und nur, wenn eine Adresse innerhalb von fünf Minuten drei oder mehr verschiedene Dateien oder Admin-Seiten anfordert. Eine Seite, die Ihre Website ausliefert, zählt nie, sodass die eigenen Administratoren einer WordPress-Website `/wp-admin` und `/wp-login.php` so oft aufrufen können, wie sie wollen. Beantwortet eine Single-Page-App eine Anfrage nach einer Datei mit Geheimnissen, etwa `/.env`, mit ihrer eigenen Seite, verlangt die Anfrage etwas, das die App nicht hat, und zählt. Eine Datei, die Ihre Website ausgeliefert hat, ist ein Leck, kein Scan: Die Regel **Sensitive file served** der Regelbibliothek eröffnet einen kritischen Fall für einen Menschen, und keine Richtlinie reagiert darauf.

Wenn Sie Scanner oder Passwortraten einschalten, in den Testlauf oder ganz, laufen die Regeln der **Regelbibliothek**, auf die sie reagiert, in Echtzeit, und die fehlenden kommen in Ihr Projekt: Eine Echtzeit-Regel löst Sekunden nach dem Eintreffen der Ereignisse aus, eine geplante liest Minuten später. Eine Regel, die jemand ausgeschaltet hat, bleibt aus. Ein Projekt führt höchstens 50 Regeln in Echtzeit aus: Darüber hinaus bleibt eine Regel bei ihrem Zeitplan, und die Karte der Richtlinie zeigt **Nach Zeitplan** daneben.

## Eine Richtlinie einschalten

:::steps
### Automatische Reaktion öffnen

Öffnen Sie **Produkte → Sicherheitsereignisse → Playbooks → Automatische Reaktion**. Jede Richtlinie hat ihre Karte: was sie tut, ein Chip mit **Aus**, **Testlauf**, **Testlauf beendet** oder **An**, und ihren Schalter.

### Den Testlauf starten

Legen Sie den Schalter der Richtlinie um. 7 Tage lang zeichnet sie auf, was sie getan hätte, und berührt keinen Datenverkehr: Der Fall sagt "Trial run: the Scanners policy would have challenged 35.205.11.131 for 1 hour." Die Karte zählt die bisherigen Adressen und was ihre Leitplanken in Ruhe gelassen haben.

### Einschalten

Wenn die Woche um ist, sagt die Karte, was die Richtlinie getan hätte, etwa "In 7 Tagen hätte sie 1.283 Adressen mit einer Challenge belegt. Keine hatte angemeldete Benutzer, und keine gehörte Ihnen. Einschalten?", und Ihre Sicherheitsverantwortlichen bekommen dasselbe per E-Mail. Klicken Sie auf **Einschalten**: Ab dann reagiert die Richtlinie.
:::

Um eine Richtlinie ohne ihre Woche Testlauf einzuschalten, öffnen Sie **Weitere Einstellungen** auf ihrer Karte und klicken Sie auf **Ohne Testlauf einschalten**. Ihre Leitplanken gelten weiterhin. Legen Sie den Schalter erneut um, um eine Richtlinie auszuschalten; nach einer ganzen Woche Testlauf wieder eingeschaltet, reagiert sie sofort.

## Die Leitplanken

- **Nie Ihre eigenen oder geschützte Adressen.** Die Einträge von **Geschützte Entitäten** und alles, was OneUptime von selbst schützt: Ihre Hosts, Cloud-Ressourcen und Prüfer, die Bereiche, die nicht im Internet liegen, der Edge vor Ihrer App und die Front-Ends und Systemdiagnosen von Google Cloud. Siehe [Sperrliste](/docs/telemetry/security-cases#sperrliste).
- **Nie eine Adresse, die über einen Proxy kam, für den nichts bürgt.** Haben die Anfragen Ihrer App die Adresse als den Client genannt, den ein privater Proxy weitergeleitet hat, und steht dieser Proxy weder unter **Vertrauenswürdige Proxys** noch gehört er zu Ihren Load Balancern, könnte er ein TCP-Proxy sein, der das `X-Forwarded-For` weitergab, das der Client geschrieben hat. Die Richtlinie überlässt die Adresse einer Person und nennt den Proxy. Ist er Ihr HTTP-Proxy, führen Sie ihn unter **Vertrauenswürdige Proxys** auf. Siehe [Proxys, die auf TCP-Ebene arbeiten](/docs/telemetry/security-events#proxys-die-auf-tcp-ebene-arbeiten).
- **Nie eine Adresse, die ein angemeldeter Benutzer in den letzten 30 Tagen verwendet hat.** Das Netz eines Büros, der Proxy eines Kunden oder das Zuhause eines Menschen: OneUptime sucht die Adresse in den Anmeldungen Ihres Identitätsanbieters und in den Anfragen, die Ihre App einem angemeldeten Benutzer beantwortet hat, denen mit einer Benutzer-ID in ihren Traces oder Logs. Woher eine Anfrage kam, liest es [wie bei einem Ereignis](/docs/telemetry/security-events#welche-adresse-ein-ereignis-nennt), und auch ihre `client.address` zählt. Nach fehlgeschlagenen Anmeldungen zählt nur, was vor ihnen kam: Eine Anmeldung, die nach fünf fehlgeschlagenen innerhalb weniger Minuten gelingt, ist ein erratenes Passwort und kein Benutzer bei der Arbeit. Eine Adresse, die es nicht prüfen kann, bleibt einem Menschen überlassen, und der Fall sagt, warum: Diese Ereignisse konnten nicht gelesen werden, die Anfragen Ihrer App sagen nicht, ob sie von ihr kamen, oder Ihre Scrub-Regeln verbergen Adressen so, dass es sie nicht zuordnen kann. Eine Adresse, von der aus gerade ein Passwort erraten wurde, wird selbst dann gesperrt.
- **Längere Sperren für eine Adresse, die wiederkommt.** Die erste Sperre dauert 1 Stunde, dann 24 Stunden, dann 7 Tage für eine Adresse, die innerhalb von 30 Tagen erneut gesperrt wird. Bekannt bösartige Adressen beginnt bei 24 Stunden.
- **Höchstens 50 automatische Sperren pro Stunde oder das von Ihnen festgelegte Limit.** Darüber hinaus hören Ihre Richtlinien auf zu sperren und alarmieren Ihre Sicherheitsverantwortlichen: Ein so großer Angriff braucht einen Menschen. Die Seite sagt das, solange es anhält. Ein Sicherheits-Administrator, Projektadministrator oder Projektinhaber kann das Limit zwischen 1 und 500 festlegen, unter **Weitere Einstellungen** unten auf der Seite: **Stundenlimit**. Ein neues Limit gilt ab der nächsten Erkennung.
- **Rückgängig bei Zweifel.** Wenn ein angemeldeter Benutzer von einer Adresse aus gesehen wird, die eine Richtlinie gesperrt hat, hebt die Richtlinie die Sperre auf und informiert Ihre Sicherheitsverantwortlichen. Ein Konto, dessen Passwort von dort aus erraten wurde, zählt nicht.

Ihre Sicherheitsverantwortlichen sind die Sicherheits-Administratoren Ihres Projekts oder, wenn es keine hat, seine Projektinhaber. Jede Adresse, die eine Leitplanke in Ruhe gelassen hat, steht mit dem Grund in ihrem Fall.

## Wo ein Ziel keine Challenge stellen kann

Cloudflare und AWS WAF stellen Challenges. Eine Firewall, die einen Sperrlisten-Feed liest, kann das nicht, daher ist die Challenge einer Richtlinie dort eine Sperre für dieselbe Zeit, und die Karte der Richtlinie und der Fall sagen das, etwa "FortiGate feed cannot challenge, so it blocks the address there for the same time." Eine Challenge, die Sie selbst setzen, wird nie zur Sperre.

## Zeit bis zur Sperre

Die Zeit bis zur Sperre läuft von der ersten Anfrage der Adresse, dem frühesten Ereignis ihrer Erkennung, bis die Sperre an Ihrem Edge greift. Die Karte jeder Richtlinie zeigt ihr 50. und 95. Perzentil Tag für Tag über die letzten 30 Tage. Ein Fall, den eine automatische Reaktion gesperrt hat, sagt das unter **Zeit bis zur Eindämmung** auf seiner **Übersicht**, etwa "Automatisch gesperrt 41s nach ihrer ersten Anfrage", und seine Zeitachse sagt, was gesperrt wurde, wo und wie schnell: "OneUptime challenged 35.205.11.131 at Cloudflare for 1 hour (Scanners policy), 41 seconds after its first request." Der Schritt der Adresse im **Reaktionsplan** des Falls ist erledigt, mit **Aufheben** daneben.

## Ihre eigene Richtlinie

Klicken Sie unter den vorgefertigten Richtlinien auf **Richtlinie erstellen**. Eine eigene Richtlinie braucht einen **Name** und das, worauf sie reagiert:

| Feld | Was es tut |
| --- | --- |
| **ATT&CK-Techniken** | Die Techniken, die eine Erkennung tragen muss, durch Kommas getrennt, etwa `T1110, T1190`. Eine Technik umfasst ihre Untertechniken. |
| **Aktion** | Unter **Weitere Felder**: **Sperren** oder **Challenge**. |
| **Erste Sperre dauert** | Unter **Weitere Felder**: 1 Stunde, 24 Stunden oder 7 Tage. Eine Adresse, die wiederkommt, wird länger gesperrt. |
| **Erkennungsregeln** | Unter **Weitere Felder**: oder eine Erkennung durch eine dieser Regeln. |
| **Nur Adressen, die Ihre Threat Intel auflistet** | Unter **Weitere Felder**: reagiert nur auf Adressen, die Ihre Threat Intel auflistet. Allein reagiert sie auf jede Erkennung zu einer solchen. |
| **Nur solange jede Anfrage abgewiesen wurde** | Unter **Weitere Felder**: reagiert nur, solange keine Anfrage der Adresse Ihre App erreicht hat. |

Eine eigene Richtlinie startet aus, läuft eine Woche im Testlauf wie eine vorgefertigte und hat dieselben Leitplanken. **Richtlinie bearbeiten** und **Richtlinie löschen** stehen auf ihrer Karte; wenn Sie sie löschen, bleiben ihre Sperren auf Ihrer Sperrliste, bis sie ablaufen.

## Fehlerbehebung

:::details Eine Richtlinie ist an, hat eine Adresse aber nicht gesperrt
Sehen Sie sich die Zeitachse des Falls an: Eine Richtlinie, die eine Adresse in Ruhe gelassen hat, sagt warum, etwa weil ein angemeldeter Benutzer sie verwendet hat. Prüfen Sie, dass ein Ziel Ihre Sperrliste durchsetzt und dass die Regeln der Richtlinie auf ihrer Karte **Echtzeit** zeigen. Sagt die Zeitachse, dass OneUptime nicht lesen konnte, was die Entscheidung braucht, sperren Sie die Adresse selbst aus dem Fall heraus.
:::

:::details Die Seite sagt, die automatischen Sperren der Stunde sind aufgebraucht
Ihre Richtlinien haben Ihr Stundenlimit für automatische Sperren erreicht, das bei 50 liegt, sofern es niemand geändert hat, und Ihre Sicherheitsverantwortlichen alarmiert. Sie machen weiter, sobald die Sperren dieser Stunde älter werden. Sehen Sie sich die Fälle des Angriffs an, und sperren Sie unter **Sperrliste** einen Bereich, wenn er aus einem Netz kommt. Ist Ihr Projekt oft so vielen Scannern ausgesetzt, klicken Sie neben dem Hinweis auf **Limit ändern** und erhöhen Sie das Limit.
:::

## Nächste Schritte

:::cards
- [Sicherheitsfälle und Playbooks](/docs/telemetry/security-cases): Bearbeiten Sie die Fälle, auf die Ihre Richtlinien reagieren, und sperren Sie per Hand.
- [Sperrlisten-Feeds](/docs/telemetry/blocklist-feeds): Setzen Sie Ihre Sperrliste an einer Firewall oder einem Proxy durch.
- [Threat Intelligence](/docs/telemetry/threat-intelligence): Die Feeds, auf die Bekannt bösartige Adressen reagiert.
:::

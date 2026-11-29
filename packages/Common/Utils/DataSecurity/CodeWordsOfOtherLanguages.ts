/*
 * THE WORDS CODE WRITES ITS LOG LINES WITH, IN THE LANGUAGES MOST USED
 * AFTER ENGLISH (#11339).
 *
 * A leak's template keeps a word only when it is one code writes log lines
 * with (CodeWords.isCodeWord, #11098, #11204): no record proves a word is
 * the code's, so a word is kept for being known, never for being unknown.
 * That vocabulary is English's, so a line a service writes in another
 * language - "Zahlung abgelehnt für <value>", "Paiement refusé pour
 * <value>" - kept none of its words, and the coding agent was handed its
 * file and line alone.
 *
 * These are the words of German, French, Spanish, Portuguese, Italian,
 * Dutch and Japanese log lines: each language's small words, what code
 * does (most often as the participle a line reports it with) and acts on,
 * and how things are. CodeWords.isCodeWord reads them as it reads
 * English's:
 *
 *  - with the endings each language inflects a word with - a plural, the
 *    gender and number of a participle ("refusée", "rechazadas",
 *    "gelöschten", "verwijderde") - down to a word of four letters at
 *    least, and never a small word's ("seit" makes no "Seiter");
 *  - as code writes them: in lower case, in capitals, capitalized where a
 *    sentence starts - and a German noun capitalized anywhere, as German
 *    writes every noun ("Die Zahlung wurde abgelehnt"), and two German
 *    nouns made one ("Zahlungsdienst"), each of five letters at least;
 *  - as an identifier's or a hyphenated word's parts ("E-Mail-Adresse",
 *    "l'utilisateur", "dell'ordine"), every part a word of a vocabulary;
 *  - a word that is also a person's name (NAME_LIKE_WORDS_OF_OTHER_LANGUAGES,
 *    as CodeWords.NAME_LIKE_WORDS for English) only in lower case;
 *  - Japanese, which runs its words together, by the words it is made of
 *    (readJapanese): its text parted into the vocabulary's words, longest
 *    first, and what is none of them - a name, a username - masked, so
 *    "田中さんの注文が失敗しました" is "<value>の注文が失敗しました". A
 *    particle of one kana is kept only beside a word of the code's: a name
 *    is made of such kana as often as not ("もも", "はな").
 *
 * None holds a person's name as a template writes one, nor a word about a
 * person - their health, beliefs, family or body: CodeWordsOfOtherLanguages
 * .test.ts reads each against Tests/Utils/DataSecurity/PeopleNames.ts, the
 * names of each language in its own letters, and log lines in each language.
 *
 * Pure, and in time in line with a word's length: lookups, a few endings
 * taken off, a word parted once.
 */

export enum CodeWordLanguage {
  German = "de",
  French = "fr",
  Spanish = "es",
  Portuguese = "pt",
  Italian = "it",
  Dutch = "nl",
}

/*
 * GERMAN. Its small words; what code does and how things are; and its
 * nouns, which German capitalizes wherever they stand - with the
 * infinitives it makes nouns of ("Fehler beim Laden").
 */
const GERMAN_SMALL: string = [
  "der die das den dem des ein eine einer eines einem einen kein keine",
  "keinen keiner keines keinem und oder aber sondern nicht nur auch noch",
  "schon bereits bitte erneut wieder mehr weniger sehr zu zum zur von vom",
  "mit ohne bei beim nach vor aus auf an am im in ins über unter durch",
  "gegen um für bis seit während wegen ab pro je als wie wenn falls weil",
  "dass ob da hier dort jetzt nun dann sonst ist sind war waren wird werden",
  "wurde wurden worden hat haben hatte hatten habe kann können konnte",
  "konnten muss müssen musste mussten soll sollen sollte darf dürfen es",
  "sie wir sich dies diese dieser dieses diesem diesen alle alles allen",
  "aller jede jeder jedes jeden jedem viele viel mehrere andere anderen",
  "anderer neu neue neuer neues neuen neuem unser unsere unserer unseres",
  "unserem unseren ihnen ihr ihre ihren ihrem ihrer ihres zuerst danach",
  "sofort",
  "später nochmal nochmals ja nein gibt gab mal",
  "sein seien wäre wären kurz bald zurück weiter insgesamt gesamt",
  "automatisch manuell",
  "möglich unmöglich",
].join(" ");

const GERMAN_CONTENT: string = [
  // What code does, as its log lines report it.
  "abgelehnt abgebrochen abgeschlossen aktualisiert angelegt angemeldet",
  "abgemeldet angefordert beendet begonnen bestätigt erstellt erzeugt",
  "gelöscht entfernt gespeichert geladen gesendet versendet verschickt",
  "empfangen erhalten gefunden gestartet gestoppt verbunden getrennt",
  "fehlgeschlagen gescheitert ausgeführt verarbeitet übermittelt übertragen",
  "hochgeladen heruntergeladen geändert hinzugefügt importiert exportiert",
  "synchronisiert validiert geprüft überprüft blockiert gesperrt entsperrt",
  "freigegeben genehmigt zurückgesetzt wiederholt versucht abgelaufen",
  "überschritten erreicht konfiguriert initialisiert registriert storniert",
  "erstattet bezahlt belastet gebucht zugewiesen eingetragen eingegangen",
  "eingegeben geöffnet geschlossen authentifiziert autorisiert verweigert",
  "unterbrochen deaktiviert aktiviert ignoriert übersprungen geplant",
  "ausgelöst aufgerufen abgerufen geschrieben gelesen kopiert verschoben",
  "umbenannt ersetzt erneuert verlängert gekündigt berechnet ermittelt",
  "geliefert versandt zugestellt bestellt zurückgegeben generiert",
  "veröffentlicht angenommen akzeptiert erkannt angezeigt fehlt fehlen",
  "läuft laufen startet wartet warten existiert existieren enthält",
  "entspricht entsprechen stimmt stimmen versuchen erforderlich ausgefüllt",
  "eingeben angeben",
  // How things are.
  "erfolgreich fehlerhaft ungültig gültig leer aktiv inaktiv offen",
  "ausstehend bereit fertig verfügbar unbekannt unerwartet zulässig",
  "unzulässig korrekt falsch maximal minimal zahlreiche vorhanden doppelt",
  "eindeutig",
  "temporär dauerhaft endgültig unterstützt veraltet beschädigt",
  "überlastet ausgelastet erreichbar unerreichbar abbrechen bestätigen",
  "ablehnen akzeptieren ausgewählt hinzufügen entfernen angefragt",
  "beantwortet freigeschaltet eingerichtet eingestellt gesetzt angehalten",
  "fortgesetzt pausiert wiederhergestellt gesichert verifiziert eingeladen",
  "erwartet verschlüsselt entschlüsselt komprimiert intern extern lokal",
  "öffentlich privat sicher unsicher schreibgeschützt",
  "vorübergehend vergeben übergeben geleert leeren melden gemeldet",
].join(" ");

const GERMAN_NOUNS: string = [
  "zahlung bestellung benutzer benutzerin benutzerkonto konto konten kunde",
  "kundin datei anfrage antwort verbindung fehler warnung sitzung datenbank",
  "server dienst auftrag aufträge rechnung lieferung versand adresse",
  "nachricht passwort passwörter kennwort schlüssel zugriff zugang",
  "zugangsdaten anmeldedaten berechtigung rolle gruppe eintrag einträge",
  "datensatz datensätze wert anmeldung abmeldung registrierung warenkorb",
  "artikel produkt betrag beträge summe währung status zustand vorgang",
  "prozess aufgabe warteschlange speicher protokoll ereignis",
  "zeitüberschreitung anzahl versuch wiederholung schnittstelle anbieter",
  "abonnement lizenz rückerstattung erstattung gutschrift überweisung karte",
  "kreditkarte zahlungsart zahlungsmethode einstellung konfiguration",
  "anwendung seite formular feld authentifizierung autorisierung ausnahme",
  "daten import export synchronisierung sekunde minute stunde datum zeit",
  "uhrzeit zeitpunkt nummer bestellnummer kundennummer rechnungsnummer",
  "menge bestand lagerbestand preis kosten gebühr steuer rabatt gutschein",
  "versandkosten empfänger absender betreff anhang inhalt format typ",
  "kategorie version aktualisierung installation bereitstellung umgebung",
  "knoten instanz pfad verzeichnis ordner zertifikat verschlüsselung",
  "signatur prüfsumme puffer speicherplatz festplatte netzwerk anschluss",
  "benachrichtigung mitteilung meldung hinweis fehlermeldung ursache grund",
  "ergebnis liste tabelle spalte zeile abfrage suche sortierung grenze",
  "grenzwert schwellenwert wiederholungsversuch zeitlimit zeitraum frist",
  "ablauf gültigkeit dauer verzögerung laufzeit beginn abschluss abbruch",
  "neustart verarbeitung ausführung übertragung übermittlung zustellung",
  "rücksendung stornierung kündigung verlängerung mitglied inhaber",
  "besitzer nutzer nutzerin mandant kombination eingabe ausgabe anforderung",
  "bestätigung zahlungsbestätigung bestellbestätigung loginversuch",
  "anmeldeversuch aktion vorlage dokument nutzung kontingent",
  // Infinitives, which German makes nouns of: "beim Laden".
  "laden speichern senden versenden verbinden trennen abrufen verarbeiten",
  "erstellen löschen aktualisieren starten stoppen beenden anmelden",
  "abmelden prüfen überprüfen schreiben lesen öffnen schließen suchen",
  "finden importieren exportieren synchronisieren hochladen herunterladen",
  "ausführen übermitteln bezahlen bestellen wiederholen initialisieren",
  "registrieren authentifizieren validieren generieren berechnen",
  "sicherung wiederherstellung arbeitsspeicher prozessor auslastung",
  "antwortzeit durchsatz fehlerrate protokollierung überwachung alarm",
  "vorfall störung wartung ausfall verfügbarkeit leistung kapazität quote",
  "prozent durchschnitt objekt element eigenschaft attribut parameter",
  "argument rückgabewert klasse methode funktion modul paket bibliothek",
  "abhängigkeit ressource sperre index schema migration freigabe",
  "veröffentlichung produktion entwicklung organisation projekt rechte",
  "einladung sicherheitscode bestätigungscode telefonnummer lieferadresse",
  "rechnungsadresse",
  "transaktion dienstleister",
].join(" ");

/*
 * The English nouns German software writes with, capitalized as German
 * writes every noun: "Der Cache wurde geleert", "Ungültiges Token".
 */
const GERMAN_LOANWORDS: string = [
  "cache token account login logout update upgrade backup browser code host",
  "port job queue webhook endpoint request response timeout cluster",
  "container deployment release build commit repository client service",
  "feature plugin tool ticket workflow pipeline dashboard monitor log event",
  "provider checkout newsletter voucher coupon api",
].join(" ");

const FRENCH_SMALL: string = [
  "le la les l un une des du de d au aux et ou mais ne n pas plus pour par",
  "avec sans sur sous dans en à est sont était étaient été être avoir ont",
  "avait sera seront ce cette ces cet c qui que qu quoi dont où si non oui",
  "déjà encore toujours trop très tous tout toute toutes votre vos notre",
  "nos sa ses leur leurs il elle ils elles on y lors après avant pendant",
  "depuis entre vers chez car donc ainsi alors puis aucun aucune plusieurs",
  "a ai as peut peuvent doit doivent veuillez aujourd hui",
  "se s nous me m te t lui eux pu fourni essayer dans",
  "vous",
].join(" ");

const FRENCH_CONTENT: string = [
  "refusé rejeté échoué créé supprimé modifié enregistré sauvegardé chargé",
  "envoyé reçu trouvé introuvable démarré arrêté redémarré connecté",
  "déconnecté terminé annulé validé vérifié bloqué verrouillé déverrouillé",
  "expiré dépassé atteint réussi traité exécuté importé exporté synchronisé",
  "initialisé configuré payé remboursé autorisé interdit accepté ouvert",
  "fermé inscrit ajouté retiré authentifié activé désactivé ignoré planifié",
  "déclenché appelé écrit copié déplacé renommé remplacé renouvelé",
  "prolongé résilié livré expédié commandé retourné réinitialisé généré",
  "calculé publié mis manquant existe existent manque correspond",
  "correspondent réessayez réessayer créer supprimer modifier enregistrer",
  "charger envoyer recevoir démarrer arrêter connecter traiter exécuter",
  "valider vérifier lire écrire ouvrir fermer trouver accéder récupérer",
  "obtenir mettre payer commander réinitialiser générer importer exporter",
  "synchroniser initialiser authentifier",
  "paiement commande utilisateur compte client fichier requête demande",
  "réponse connexion déconnexion erreur avertissement session base données",
  "serveur service tâche facture livraison expédition adresse courriel",
  "message mot passe jeton clé accès autorisation permission rôle groupe",
  "membre équipe organisation projet entrée enregistrement valeur champ",
  "formulaire panier article produit stock prix montant somme devise remise",
  "statut état processus file attente délai tentative fournisseur",
  "abonnement licence remboursement virement carte banque paramètre",
  "configuration application version mise jour droit identifiant numéro",
  "code seconde minute heure date durée limite nombre type format liste",
  "résultat recherche filtre événement journal notification dossier",
  "répertoire chemin téléchargement envoi réception certificat",
  "authentification exception information page",
  "invalide valide vide plein actif inactif prêt disponible indisponible",
  "requis obligatoire inconnu inattendu incorrect correct succès échec",
  "impossible possible nouveau nouvel nouvelle nombreux nombreuses",
  "chargement synchronisation arrêt définitivement automatiquement",
  "manuellement suppression création modification validation",
  "vérification inscription désinscription invitation invité confirmé",
  "confirmation sauvegarde restauration restauré sécurité sécurisé chiffré",
  "déchiffré compressé attendu prévu supporté obsolète corrompu surchargé",
  "accessible inaccessible retour suivant précédent annuler confirmer",
  "refuser accepter sélectionner sélectionné choisir choisi appliqué",
  "appliquer défini définir paramétré programmé suspendu repris",
  "interrompu rétabli mémoire processeur charge temps débit taux alerte",
  "incident panne maintenance disponibilité performance capacité quota",
  "total moyenne pourcentage objet élément propriété attribut argument",
  "classe méthode fonction module paquet bibliothèque dépendance",
  "ressource verrou index schéma table migration déploiement",
  "environnement production développement téléphone",
  "transaction prestataire temporairement utilisé utiliser joindre",
  "joignable injoignable vidé vider confié transporteur reconnecter",
  "reconnecté",
].join(" ");

const SPANISH_SMALL: string = [
  "el la los las lo un una unos unas de del al en con sin por para y e o u",
  "pero no sí ya es fue fueron está están estaba estaban ha han había",
  "habían será serán se su sus que cuando donde si muy más menos todo todos",
  "toda todas este esta estos estas ese esos esas durante tras desde hasta",
  "entre sobre hacia contra según mientras porque aunque también ni puede",
  "pueden debe deben vez otra otro ningún ninguna ninguno varios varias",
  "demasiados demasiadas pudo",
  "nuestro nuestra nuestros nuestras favor estar ser haber hay debería",
  "deberían",
  "sido",
].join(" ");

const SPANISH_CONTENT: string = [
  "rechazado fallido falló creado eliminado borrado actualizado guardado",
  "cargado enviado recibido encontrado iniciado detenido conectado",
  "desconectado completado cancelado validado verificado bloqueado",
  "desbloqueado caducado expirado excedido superado alcanzado procesado",
  "ejecutado importado exportado sincronizado inicializado configurado",
  "pagado reembolsado autorizado aceptado abierto cerrado registrado",
  "denegado agregado añadido modificado autenticado activado desactivado",
  "ignorado programado llamado escrito copiado movido renombrado",
  "reemplazado renovado entregado devuelto restablecido generado calculado",
  "publicado existe existen falta faltan coincide coinciden intente",
  "inténtelo nuevamente crear eliminar guardar cargar enviar recibir",
  "iniciar detener conectar procesar ejecutar reintentar validar verificar",
  "leer escribir abrir cerrar encontrar acceder obtener actualizar pagar",
  "restablecer generar",
  "pago pedido orden usuario cuenta cliente archivo fichero carpeta ruta",
  "solicitud petición respuesta conexión conexiones error errores",
  "advertencia aviso información sesión base datos servidor servicio tarea",
  "factura envío entrega dirección correo electrónico mensaje notificación",
  "contraseña clave certificado acceso permiso rol grupo miembro equipo",
  "proyecto organización registro valor campo formulario página proceso",
  "cola tiempo espera intento evento configuración parámetro aplicación",
  "versión actualización estado número código fecha hora segundo minuto",
  "límite cantidad importe monto total precio moneda descuento cupón",
  "carrito producto artículo existencias inventario lista resultado",
  "búsqueda filtro enlace suscripción licencia reembolso transferencia",
  "tarjeta banco proveedor autenticación excepción token",
  "inválido válido vacío activo inactivo listo disponible requerido",
  "obligatorio desconocido inesperado incorrecto correcto pendiente éxito",
  "correctamente exitosamente posible imposible nuevo nueva",
  "credencial agotado sincronización importación fallado",
  "permanentemente automáticamente manualmente usado utilizado alcanzable",
  "eliminación creación modificación validación verificación inscripción",
  "invitación invitado confirmado confirmación copia respaldo restauración",
  "restaurado seguridad seguro cifrado descifrado comprimido esperado",
  "previsto soportado compatible obsoleto dañado corrupto sobrecargado",
  "accesible inaccesible siguiente anterior cancelar confirmar rechazar",
  "aceptar seleccionar seleccionado elegir aplicado aplicar definido",
  "definir suspendido reanudado interrumpido memoria procesador carga",
  "alerta incidente fallo mantenimiento disponibilidad rendimiento",
  "capacidad cuota promedio porcentaje objeto elemento propiedad atributo",
  "argumento clase método función módulo paquete biblioteca dependencia",
  "recurso bloqueo índice esquema tabla migración despliegue entorno",
  "producción desarrollo teléfono",
  "transacción temporalmente contactar uso vaciado vaciar transporte",
  "transportista volver vuelva",
  "empresa caché",
].join(" ");

const PORTUGUESE_SMALL: string = [
  "o a os as um uma de do da dos das no na nos nas em ao à com sem por pelo",
  "pela para e ou mas não sim já é são foi foram está estão estava será se",
  "seu sua seus suas que quando onde muito mais menos todo todos toda todas",
  "este esta durante após desde até entre sobre também nenhum nenhuma",
  "vários várias muitas muitos pode podem deve devem",
  "essa essas esse esses isso isto aos nosso nossa nossos nossas ser",
  "estar ter fez fazer feito pôde",
  "faça",
].join(" ");

const PORTUGUESE_CONTENT: string = [
  "recusado falhou falhado criado excluído removido atualizado salvo",
  "guardado carregado enviado recebido encontrado iniciado parado",
  "conectado desconectado concluído cancelado validado verificado",
  "bloqueado desbloqueado expirado excedido atingido processado executado",
  "importado exportado sincronizado inicializado configurado pago",
  "reembolsado autorizado aceito aberto fechado registrado negado",
  "adicionado modificado autenticado ativado desativado ignorado agendado",
  "chamado escrito copiado movido renomeado substituído renovado entregue",
  "devolvido redefinido gerado calculado publicado existe existem falta",
  "faltam corresponde correspondem tente novamente criar excluir remover",
  "salvar carregar enviar receber iniciar parar conectar processar",
  "executar validar verificar ler escrever abrir fechar encontrar acessar",
  "obter atualizar pagar redefinir gerar",
  "pagamento pedido usuário utilizador conta cliente arquivo ficheiro",
  "pasta caminho solicitação requisição resposta conexão ligação erro",
  "aviso informação sessão banco dados servidor serviço tarefa fatura",
  "entrega envio endereço mensagem notificação senha chave certificado",
  "acesso permissão papel grupo membro equipe equipa projeto organização",
  "registro registo valor campo formulário página processo fila tempo",
  "limite tentativa evento configuração parâmetro aplicação aplicativo",
  "versão atualização estado número código hora segundo minuto quantidade",
  "montante total preço moeda desconto cupom carrinho produto item estoque",
  "lista resultado busca pesquisa filtro assinatura licença reembolso",
  "transferência cartão fornecedor autenticação exceção token",
  "inválido válido vazio ativo inativo pronto disponível indisponível",
  "obrigatório desconhecido inesperado incorreto correto pendente sucesso",
  "falha esgotado possível impossível",
  "credencial cadastrado cadastro cadastrar sincronização importação",
  "encerrar tentar permanentemente automaticamente manualmente usado",
  "utilizado exclusão criação modificação validação verificação inscrição",
  "convite convidado confirmado confirmação cópia backup restauração",
  "restaurado segurança seguro criptografado compactado esperado previsto",
  "suportado compatível obsoleto corrompido sobrecarregado acessível",
  "inacessível próximo anterior cancelar confirmar recusar aceitar",
  "selecionar selecionado escolher aplicado aplicar definido definir",
  "suspenso retomado interrompido restabelecido memória processador carga",
  "alerta incidente manutenção disponibilidade desempenho capacidade cota",
  "média porcentagem objeto elemento propriedade atributo argumento",
  "classe método função módulo pacote biblioteca dependência recurso",
  "bloqueio índice esquema tabela migração implantação ambiente produção",
  "desenvolvimento telefone disponível",
  "novo novamente provedor transação contatar contactar temporariamente",
  "uso transportadora transporte limpo limpar expirar",
].join(" ");

const ITALIAN_SMALL: string = [
  "il lo la i gli le l un uno una di del dello della dei degli delle dell",
  "a al allo alla ai agli alle all da dal dallo dalla dai dagli dalle dall",
  "in nel nello nella nei negli nelle nell con su sul sullo sulla sui",
  "sugli sulle sull per tra fra e ed o ma non sì già è sono era erano",
  "stato stata stati state sarà saranno si ci c suo sua suoi sue che",
  "quando dove se molto più meno tutto tutti tutta tutte questo questa",
  "questi queste quel quello quella quest quell durante dopo senza verso",
  "contro anche sempre ogni alcuni alcune altro altra altri altre può",
  "possono deve devono nessun nessuno nessuna troppi troppe",
  "ha hanno essere dovrebbe dovrebbero nostro nostra nostri nostre corso",
  "tuo tua tuoi tue",
].join(" ");

const ITALIAN_CONTENT: string = [
  "rifiutato fallito creato eliminato cancellato rimosso aggiornato salvato",
  "caricato inviato ricevuto trovato avviato fermato interrotto connesso",
  "disconnesso completato annullato validato verificato bloccato",
  "sbloccato scaduto superato raggiunto elaborato eseguito importato",
  "esportato sincronizzato inizializzato configurato pagato rimborsato",
  "autorizzato accettato aperto chiuso registrato riuscito negato aggiunto",
  "modificato autenticato attivato disattivato ignorato pianificato",
  "chiamato scritto copiato spostato rinominato sostituito rinnovato",
  "consegnato spedito restituito reimpostato generato calcolato",
  "pubblicato esiste esistono manca mancano mancante corrisponde",
  "corrispondono riprova riprovare creare eliminare salvare caricare",
  "inviare ricevere avviare fermare connettere elaborare eseguire validare",
  "verificare leggere scrivere aprire chiudere trovare accedere ottenere",
  "aggiornare pagare reimpostare generare",
  "pagamento ordine utente account conto cliente file cartella percorso",
  "richiesta risposta connessione errore avviso avvertenza informazione",
  "sessione database server servizio attività fattura consegna spedizione",
  "indirizzo messaggio notifica password chiave certificato accesso",
  "permesso autorizzazione ruolo gruppo membro squadra progetto",
  "organizzazione voce record valore campo modulo pagina processo coda",
  "tempo tentativo evento registro configurazione parametro applicazione",
  "versione aggiornamento numero codice data secondo minuto limite",
  "quantità importo totale prezzo valuta sconto carrello prodotto articolo",
  "magazzino elenco lista risultato ricerca filtro collegamento",
  "abbonamento licenza rimborso bonifico carta banca fornitore",
  "autenticazione eccezione token",
  "valido vuoto attivo inattivo pronto disponibile indisponibile",
  "richiesto obbligatorio sconosciuto inatteso imprevisto errato corretto",
  "successo impossibile possibile nuovo nuovamente",
  "credenziale corrispondente dato salvataggio caricamento",
  "sincronizzazione importazione chiusura effettuato permanentemente",
  "automaticamente manualmente usato utilizzato raggiungibile",
  "irraggiungibile eliminazione creazione modifica convalida verifica",
  "iscrizione invito invitato confermato conferma copia backup ripristino",
  "ripristinato sicurezza sicuro cifrato compresso previsto atteso",
  "supportato compatibile obsoleto danneggiato corrotto sovraccarico",
  "accessibile inaccessibile successivo precedente annullare confermare",
  "rifiutare accettare selezionare selezionato scegliere applicato",
  "applicare definito definire sospeso ripreso memoria processore carico",
  "allarme incidente guasto manutenzione disponibilità prestazioni",
  "capacità quota media percentuale oggetto elemento proprietà attributo",
  "argomento classe metodo funzione pacchetto libreria dipendenza risorsa",
  "blocco indice schema tabella migrazione distribuzione ambiente",
  "produzione sviluppo telefono ricezione",
  "transazione contattare temporaneamente uso affidato corriere svuotato",
  "svuotare invio",
  "accedi controlla inserisci contatta attendi aggiorna",
].join(" ");

const DUTCH_SMALL: string = [
  "de het een en of maar niet geen voor van met zonder bij naar uit op aan",
  "in over onder door tegen om tot is zijn was waren wordt worden werd",
  "werden heeft hebben had kan kon kunnen moet moeten zal zou al nog ook",
  "als hoe wanneer omdat dat dit deze die er hier daar nu dan toch alle",
  "alles opnieuw tijdens na sinds per uw u we te veel",
  "mag mogen jouw je dus wel",
].join(" ");

const DUTCH_CONTENT: string = [
  "geweigerd mislukt aangemaakt gemaakt verwijderd bijgewerkt opgeslagen",
  "geladen verzonden verstuurd ontvangen gevonden gestart gestopt",
  "verbonden verbroken voltooid geannuleerd gevalideerd gecontroleerd",
  "geverifieerd geblokkeerd ontgrendeld verlopen overschreden bereikt",
  "verwerkt uitgevoerd geïmporteerd geëxporteerd gesynchroniseerd",
  "geïnitialiseerd geconfigureerd betaald terugbetaald geautoriseerd",
  "geaccepteerd geopend gesloten geregistreerd geslaagd toegevoegd",
  "gewijzigd geauthenticeerd geactiveerd gedeactiveerd genegeerd gepland",
  "aangeroepen gelezen geschreven gekopieerd verplaatst hernoemd vervangen",
  "vernieuwd geleverd geretourneerd gereset gegenereerd berekend",
  "gepubliceerd bestaat bestaan ontbreekt ontbreken overeen probeer later",
  "aanmaken verwijderen opslaan laden verzenden starten stoppen verbinden",
  "verwerken uitvoeren valideren controleren lezen schrijven openen",
  "sluiten vinden ophalen bijwerken betalen resetten genereren",
  "betaling bestelling gebruiker account rekening klant bestand verzoek",
  "aanvraag antwoord verbinding fout waarschuwing sessie database server",
  "dienst taak factuur levering verzending adres bericht melding",
  "wachtwoord token sleutel certificaat toegang machtiging rechten groep",
  "organisatie project record waarde formulier pagina proces wachtrij",
  "poging gebeurtenis logboek configuratie instelling parameter applicatie",
  "versie status nummer code datum seconde minuut limiet aantal bedrag",
  "totaal valuta korting winkelwagen product artikel voorraad lijst",
  "resultaat zoekopdracht filter abonnement licentie terugbetaling",
  "overboeking leverancier authenticatie uitzondering informatie gegevens",
  "succesvol ongeldig geldig leeg actief inactief gereed beschikbaar",
  "onbeschikbaar vereist verplicht onbekend onverwacht onjuist juist",
  "mogelijk onmogelijk nieuw",
  "combinatie mailadres emailadres opgegeven loginpoging inlogpoging",
  "inloggegevens gebruikersaccount betaaldienst synchronisatie proberen",
  "veld ingelogd uitgelogd inloggen uitloggen maken permanent automatisch",
  "handmatig verwijdering wijziging validatie verificatie registratie",
  "uitnodiging uitgenodigd bevestigd bevestiging kopie herstel hersteld",
  "beveiliging beveiligd versleuteld gecomprimeerd verwacht ondersteund",
  "verouderd beschadigd overbelast toegankelijk ontoegankelijk volgende",
  "vorige annuleren bevestigen weigeren accepteren selecteren",
  "geselecteerd kiezen toegepast toepassen gedefinieerd gepauzeerd hervat",
  "onderbroken geheugen processor belasting storing onderhoud",
  "beschikbaarheid prestaties capaciteit quotum gemiddelde percentage",
  "object element eigenschap attribuut argument klasse methode functie",
  "module pakket bibliotheek afhankelijkheid bron vergrendeling index",
  "schema tabel migratie uitrol omgeving productie ontwikkeling telefoon",
  "transactie bereiken bereikbaar onbereikbaar tijdelijk gebruik gebruikt",
  "gebruiken zending overgedragen vervoerder geleegd legen",
  "betaalprovider",
].join(" ");

/*
 * The vocabularies' words that are also people's names, in the languages
 * they are words of: kept only in lower case, never as a template writes a
 * name. CodeWordsOfOtherLanguages.test.ts reads every name it holds
 * against the vocabularies, so a name they would keep is listed here or
 * fails it.
 */
export const NAME_LIKE_WORDS_OF_OTHER_LANGUAGES: ReadonlySet<string> =
  new Set<string>([
    "allen",
    "campos",
    "carta",
    "conte",
    "conti",
    "das",
    "han",
    "neuer",
    "secondo",
    "sem",
    "van",
    "vos",
  ]);

// The shortest base an ending is taken off down to: "neue" is listed, never "neu" + "e".
const MIN_BASE_LENGTH: number = 4;

// The shortest part of a German noun made of two.
const MIN_COMPOUND_PART_LENGTH: number = 5;

// The longest word read as another language's: none of theirs, nor two German nouns made one, is longer.
export const MAX_WORD_LENGTH_OF_OTHER_LANGUAGES: number = 64;

function setOf(...lists: Array<string>): Set<string> {
  const words: Set<string> = new Set<string>();

  for (const list of lists) {
    for (const word of list.split(" ")) {
      if (word) {
        words.add(word);
      }
    }
  }

  return words;
}

interface LanguageWords {
  small: ReadonlySet<string>;
  // Read with the language's endings.
  content: ReadonlySet<string>;
  endings: ReadonlyArray<[ending: string, replacement: string]>;
}

const LANGUAGES: ReadonlyMap<CodeWordLanguage, LanguageWords> = new Map<
  CodeWordLanguage,
  LanguageWords
>([
  [
    CodeWordLanguage.German,
    {
      small: setOf(GERMAN_SMALL),
      content: setOf(GERMAN_CONTENT, GERMAN_NOUNS, GERMAN_LOANWORDS),
      // Of a participle or an adjective (-e, -en, -er, -es, -em), a plural (-e, -en, -n, -s, -nen), a genitive (-s, -es).
      endings: [
        ["e", ""],
        ["en", ""],
        ["er", ""],
        ["es", ""],
        ["em", ""],
        ["n", ""],
        ["s", ""],
        ["nen", ""],
      ],
    },
  ],
  [
    CodeWordLanguage.French,
    {
      small: setOf(FRENCH_SMALL),
      content: setOf(FRENCH_CONTENT),
      // refusée, refusés, refusées; commandes, nouveaux, invalides.
      endings: [
        ["ée", "é"],
        ["és", "é"],
        ["ées", "é"],
        ["s", ""],
        ["x", ""],
        ["e", ""],
        ["es", ""],
      ],
    },
  ],
  [
    CodeWordLanguage.Spanish,
    {
      small: setOf(SPANISH_SMALL),
      content: setOf(SPANISH_CONTENT),
      /*
       * rechazada, rechazados, rechazadas; usuarios, errores; reintentando,
       * deteniendo; rechazó, recibió.
       */
      endings: [
        ["a", "o"],
        ["os", "o"],
        ["as", "o"],
        ["s", ""],
        ["es", ""],
        ["ando", "ar"],
        ["iendo", "er"],
        ["iendo", "ir"],
        ["ó", "ar"],
        ["ió", "er"],
        ["ió", "ir"],
      ],
    },
  ],
  [
    CodeWordLanguage.Portuguese,
    {
      small: setOf(PORTUGUESE_SMALL),
      content: setOf(PORTUGUESE_CONTENT),
      /*
       * recusada, recusados, recusadas; pedidos; conexões, credenciais,
       * disponíveis; tentando, recebendo, abrindo; recusou.
       */
      endings: [
        ["a", "o"],
        ["os", "o"],
        ["as", "o"],
        ["s", ""],
        ["es", ""],
        ["ões", "ão"],
        ["ais", "al"],
        ["eis", "el"],
        ["íveis", "ível"],
        ["ando", "ar"],
        ["endo", "er"],
        ["indo", "ir"],
        ["ou", "ar"],
      ],
    },
  ],
  [
    CodeWordLanguage.Italian,
    {
      small: setOf(ITALIAN_SMALL),
      content: setOf(ITALIAN_CONTENT),
      // rifiutata, rifiutati, rifiutate; utenti; fatture; elaborando; connettersi.
      endings: [
        ["a", "o"],
        ["i", "o"],
        ["e", "o"],
        ["i", "e"],
        ["e", "a"],
        ["ando", "are"],
        ["endo", "ere"],
        ["endo", "ire"],
        ["rsi", "re"],
      ],
    },
  ],
  [
    CodeWordLanguage.Dutch,
    {
      small: setOf(DUTCH_SMALL),
      content: setOf(DUTCH_CONTENT),
      // verwijderde; bestellingen, gebruikers, seconden.
      endings: [
        ["e", ""],
        ["en", ""],
        ["n", ""],
        ["s", ""],
      ],
    },
  ],
]);

const GERMAN_NOUN_WORDS: ReadonlySet<string> = setOf(
  GERMAN_NOUNS,
  GERMAN_LOANWORDS,
);

// German's formal "you", capitalized wherever it stands: "Versuchen Sie es erneut", "Ihre Bestellung".
const GERMAN_FORMAL_PRONOUNS: ReadonlySet<string> = setOf(
  "sie ihnen ihr ihre ihren ihrem ihrer ihres",
);

// Every word each language's vocabulary holds as written: what the tests read.
export const VOCABULARIES_OF_OTHER_LANGUAGES: ReadonlyMap<
  CodeWordLanguage,
  ReadonlySet<string>
> = new Map<CodeWordLanguage, ReadonlySet<string>>(
  Array.from(LANGUAGES.entries()).map(
    ([language, words]: [CodeWordLanguage, LanguageWords]): [
      CodeWordLanguage,
      ReadonlySet<string>,
    ] => {
      return [language, new Set<string>([...words.small, ...words.content])];
    },
  ),
);

// The base forms a lower-case word of a language could be an inflection of.
export function inflectionsIn(
  language: CodeWordLanguage,
  lower: string,
): Array<string> {
  const words: LanguageWords | undefined = LANGUAGES.get(language);
  const bases: Array<string> = [];

  if (!words) {
    return bases;
  }

  for (const [ending, replacement] of words.endings) {
    if (!lower.endsWith(ending)) {
      continue;
    }

    const base: string = lower.slice(0, -ending.length) + replacement;

    if (base.length >= MIN_BASE_LENGTH) {
      bases.push(base);
    }
  }

  return bases;
}

// Whether a lower-case word is a content word of a language, as written or inflected.
function isContentWordOf(language: CodeWordLanguage, lower: string): boolean {
  const words: LanguageWords = LANGUAGES.get(language)!;

  if (words.content.has(lower)) {
    return true;
  }

  return inflectionsIn(language, lower).some((base: string): boolean => {
    return words.content.has(base);
  });
}

// Whether a lower-case word is a word of a language's vocabulary: a small word as written, a content word inflected too.
export function isWordOfLanguage(
  language: CodeWordLanguage,
  lower: string,
): boolean {
  const words: LanguageWords | undefined = LANGUAGES.get(language);

  if (!words) {
    return false;
  }

  return words.small.has(lower) || isContentWordOf(language, lower);
}

// Whether a lower-case German word is a noun of the vocabulary's, as written or inflected.
function isGermanNounAsWritten(lower: string): boolean {
  if (GERMAN_NOUN_WORDS.has(lower)) {
    return true;
  }

  return inflectionsIn(CodeWordLanguage.German, lower).some(
    (base: string): boolean => {
      return GERMAN_NOUN_WORDS.has(base);
    },
  );
}

/*
 * Whether a lower-case German word is two of the vocabulary's nouns made
 * one, as German writes a compound - "zahlungsdienst", "benutzerkonten" -
 * each of five letters at least, an "s" between them or none.
 */
function isGermanCompound(lower: string): boolean {
  if (lower.length > MAX_WORD_LENGTH_OF_OTHER_LANGUAGES) {
    return false;
  }

  for (
    let at: number = MIN_COMPOUND_PART_LENGTH;
    at <= lower.length - MIN_COMPOUND_PART_LENGTH;
    at++
  ) {
    if (!isGermanNounAsWritten(lower.slice(at))) {
      continue;
    }

    const head: string = lower.slice(0, at);

    if (
      GERMAN_NOUN_WORDS.has(head) ||
      (head.endsWith("s") &&
        head.length > MIN_COMPOUND_PART_LENGTH &&
        GERMAN_NOUN_WORDS.has(head.slice(0, -1)))
    ) {
      return true;
    }
  }

  return false;
}

/*
 * Whether German writes a lower-case word of its vocabulary capitalized
 * wherever it stands: a noun - one of the vocabulary's, inflected, or two
 * of them made one - or its formal "you" ("Sie", "Ihre").
 */
export function isCapitalizedAnywhereInGerman(lower: string): boolean {
  if (lower.length > MAX_WORD_LENGTH_OF_OTHER_LANGUAGES) {
    return false;
  }

  return (
    GERMAN_FORMAL_PRONOUNS.has(lower) ||
    isGermanNounAsWritten(lower) ||
    isGermanCompound(lower)
  );
}

// Whether a lower-case word is a word of any of these languages' vocabularies.
export function isWordOfOtherLanguage(lower: string): boolean {
  if (lower.length > MAX_WORD_LENGTH_OF_OTHER_LANGUAGES) {
    return false;
  }

  for (const language of LANGUAGES.keys()) {
    if (isWordOfLanguage(language, lower)) {
      return true;
    }
  }

  return isGermanCompound(lower);
}

// Whether a lower-case word is a name these vocabularies keep only in lower case.
export function isNameLikeInOtherLanguage(lower: string): boolean {
  return NAME_LIKE_WORDS_OF_OTHER_LANGUAGES.has(lower);
}

/*
 * JAPANESE. Its particles, of one kana each; and its words of two
 * characters or more: the endings of its verbs, the loanwords software is
 * written with in katakana, and the kanji compounds of what code does and
 * acts on. No kanji alone: a person's name is made of them.
 */
const JAPANESE_PARTICLES: string = "の が を に で は と も へ や か な";

const JAPANESE_WORDS: string = [
  // What ends a verb or a sentence.
  "しました されました しています されています している されている した",
  "された する される して します しない しません しませんでした",
  "されません されませんでした されていません できません できませんでした",
  "できない できます できました ません ました です でした ます ありません",
  "ではありません ない ある あります いません いる います ください",
  "してください 済み から まで など ため として について による により",
  "での への との には では とは にも でも ことができません",
  "ことができませんでした",
  "見つかりません 見つかりませんでした 切れました 切れています 正しく",
  "多すぎます 一致しません 存在しません 存在しない 予期しない",
  // Loanwords software is written with.
  "ユーザー ユーザ アカウント ファイル リクエスト レスポンス エラー",
  "ワーニング パスワード トークン セッション データベース データ サーバー",
  "サーバ サービス ジョブ キュー タスク タイムアウト ログイン ログアウト",
  "サインイン サインアップ メール メッセージ キャッシュ ストレージ",
  "バケット ログ イベント カード キャンセル リトライ クライアント",
  "ブラウザ ブラウザー ページ フォーム ワーカー スレッド プロセス メモリ",
  "ディスク ネットワーク ホスト ポート アプリケーション アプリ プロバイダー",
  "プロバイダ レコード キー エンドポイント サブスクリプション ライセンス",
  "ステータス アクセス グループ ロール オーダー コード ロック アンロック",
  "クリア リセット インストール アップデート バージョン ダウンロード",
  "アップロード インポート エクスポート コピー フォルダ フォルダー",
  "ディレクトリ パス クエリ テーブル カラム インデックス スキーマ",
  "トランザクション コミット ロールバック デッドロック コネクション",
  "ソケット プロトコル ヘッダー ヘッダ パラメータ パラメーター オプション",
  "フィールド バリデーション フォーマット サイズ レート リミット クォータ",
  "ヘルスチェック メトリクス トレース デバッグ アラート インシデント",
  "メンテナンス デプロイ ビルド リリース コンテナ ノード クラスター",
  "クラスタ インスタンス リージョン プロキシ ゲートウェイ ドメイン",
  "ハッシュ ペイロード ウェブフック コールバック リダイレクト クッキー",
  "デバイス プラットフォーム プッシュ プラン インボイス クーポン ポイント",
  "カート チェックアウト メンバー",
  // What code does and acts on, and how things are.
  "支払い 支払 決済 注文 顧客 要求 応答 接続 切断 警告 失敗 成功 完了",
  "開始 終了 停止 起動 作成 削除 更新 保存 読み込み 書き込み 送信 受信",
  "取得 検索 処理 実行 登録 認証 認可 期限切れ 期限 無効 有効 不正 拒否",
  "承認 許可 権限 設定 初期化 同期 再試行 試行 回数 上限 超過 到達 請求",
  "請求書 返金 銀行 口座 振込 配送 配達 発送 出荷 返品 住所 通知 不明",
  "正常 異常 中止 取り消し 取消 確認 検証 変更 追加 処理中 実行中 接続中",
  "送信中 送信済み 発生 例外 一覧 情報 詳細 結果 状態 時間 時刻 日時",
  "番号 件数 金額 商品 在庫 在庫切れ 入力 出力 項目 必須 形式 不足",
  "読み取り 一致 記録 秒後 分後 呼び出し 証明書 暗号化 署名 割引 値引き",
  "利用 利用者 会員 管理者 ログイン中 再起動 再送信 再接続 無効化 有効化",
  "この その 新しい 新しく 新規 保存中 読み込み中 更新中 起動中 停止中",
  "同期中 検索中 作成中 削除中 受信中 取得中 通信中 メンテナンス中",
  "もう一度 再ログイン 中断 再開 一時停止 復元 バックアップ セキュリティ",
  "圧縮 想定 対応 非対応 古い 破損 過負荷 利用可能 利用不可 確定 選択",
  "適用 定義 負荷 障害 保守 可用性 性能 パフォーマンス 容量 割り当て 平均",
  "割合 オブジェクト 要素 プロパティ 属性 引数 クラス メソッド 関数",
  "モジュール パッケージ ライブラリ 依存関係 リソース マイグレーション",
  "環境 本番 開発 テスト 電話番号",
  "取引 一時的 一時的に 既に すでに 使用 使用中 業者 配送業者 引き渡し",
  "引き渡 再度",
  "アドレス メールアドレス",
].join(" ");

const JAPANESE_PARTICLE_SET: ReadonlySet<string> = setOf(JAPANESE_PARTICLES);
const JAPANESE_WORD_SET: ReadonlySet<string> = setOf(JAPANESE_WORDS);

// Every word and particle of the Japanese vocabulary: what the tests read.
export const JAPANESE_VOCABULARY: ReadonlySet<string> = new Set<string>([
  ...JAPANESE_PARTICLE_SET,
  ...JAPANESE_WORD_SET,
]);

/*
 * The lengths of the words that start with each character, longest first:
 * where no word starts, nothing is looked up.
 */
const WORD_LENGTHS_BY_FIRST_CHARACTER: ReadonlyMap<
  string,
  ReadonlyArray<number>
> = ((): Map<string, Array<number>> => {
  const lengths: Map<string, Array<number>> = new Map<string, Array<number>>();

  for (const word of JAPANESE_WORD_SET) {
    const first: string = word[0]!;
    const ofFirst: Array<number> = lengths.get(first) || [];

    if (!ofFirst.includes(word.length)) {
      ofFirst.push(word.length);
    }

    lengths.set(first, ofFirst);
  }

  for (const ofFirst of lengths.values()) {
    ofFirst.sort((a: number, b: number): number => {
      return b - a;
    });
  }

  return lengths;
})();

// The scripts Japanese is written in, and katakana's prolonged sound mark.
const JAPANESE_CHARACTER: RegExp =
  /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ー々]/u;

// Whether a text holds a character of the scripts Japanese is written in.
export function holdsJapanese(text: string): boolean {
  return JAPANESE_CHARACTER.test(text);
}

export enum JapanesePartKind {
  // A word of the vocabulary of two characters or more.
  Word = "Word",
  // A particle of the vocabulary, of one kana.
  Particle = "Particle",
  // Characters of Japanese's scripts no word of the vocabulary is.
  Unknown = "Unknown",
  // A run of another script's characters - a username, an identifier - for the caller to judge.
  Other = "Other",
}

export interface JapanesePart {
  text: string;
  kind: JapanesePartKind;
}

/*
 * A text of the scripts Japanese is written in - with what else a word
 * runs into there, a username's letters, digits - parted into the words of
 * the vocabulary, the longest one at each place first, the runs of what is
 * none of them, and the runs of another script: "田中さんの注文が失敗しま
 * した" is 田中さん, の, 注文, が, 失敗, しました. In time in line with the
 * text's length times the number of words that start with one character.
 */
export function readJapanese(text: string): Array<JapanesePart> {
  const parts: Array<JapanesePart> = [];
  let unknownFrom: number = -1;

  const endUnknown: (at: number) => void = (at: number): void => {
    if (unknownFrom >= 0) {
      parts.push({
        text: text.slice(unknownFrom, at),
        kind: JapanesePartKind.Unknown,
      });
      unknownFrom = -1;
    }
  };

  let at: number = 0;

  while (at < text.length) {
    if (!JAPANESE_CHARACTER.test(text[at]!)) {
      endUnknown(at);

      let end: number = at + 1;

      while (end < text.length && !JAPANESE_CHARACTER.test(text[end]!)) {
        end++;
      }

      parts.push({ text: text.slice(at, end), kind: JapanesePartKind.Other });
      at = end;
      continue;
    }

    let matched: number = 0;

    for (const length of WORD_LENGTHS_BY_FIRST_CHARACTER.get(text[at]!) || []) {
      if (
        at + length <= text.length &&
        JAPANESE_WORD_SET.has(text.slice(at, at + length))
      ) {
        matched = length;
        break;
      }
    }

    if (matched > 0) {
      endUnknown(at);
      parts.push({
        text: text.slice(at, at + matched),
        kind: JapanesePartKind.Word,
      });
      at += matched;
      continue;
    }

    if (JAPANESE_PARTICLE_SET.has(text[at]!)) {
      endUnknown(at);
      parts.push({ text: text[at]!, kind: JapanesePartKind.Particle });
      at++;
      continue;
    }

    if (unknownFrom < 0) {
      unknownFrom = at;
    }

    at++;
  }

  endUnknown(text.length);

  return parts;
}

/*
 * Which parts of a Japanese text are the code's: its words, a run of
 * another script `isKeptElsewhere` keeps, and a particle beside either of
 * those - never a particle among what is none of them, nor one beside
 * another: names are made of such kana as often as not ("もも", "はな",
 * "とも"), and the particles that go together are words of the vocabulary
 * ("には", "での").
 */
export function keptJapaneseParts(
  parts: ReadonlyArray<JapanesePart>,
  isKeptElsewhere: (run: string) => boolean,
): Array<boolean> {
  const isWordKept: Array<boolean> = parts.map(
    (part: JapanesePart): boolean => {
      switch (part.kind) {
        case JapanesePartKind.Word:
          return true;
        case JapanesePartKind.Other:
          return isKeptElsewhere(part.text);
        default:
          return false;
      }
    },
  );

  return parts.map((part: JapanesePart, index: number): boolean => {
    if (part.kind !== JapanesePartKind.Particle) {
      return isWordKept[index]!;
    }

    if (
      parts[index - 1]?.kind === JapanesePartKind.Particle ||
      parts[index + 1]?.kind === JapanesePartKind.Particle
    ) {
      return false;
    }

    return Boolean(isWordKept[index - 1]) || Boolean(isWordKept[index + 1]);
  });
}

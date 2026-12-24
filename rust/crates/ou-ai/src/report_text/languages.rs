//! The words a report's headings and the labels of its impact are written with, in every
//! language the Dashboard reads (`InvestigationReportLanguages.ts`).
//!
//! The Dashboard keeps the same table, and lays a report out by it: a test compares the two word
//! by word, so that neither changes alone.

use std::collections::HashMap;
use std::sync::LazyLock;

use unicode_normalization::UnicodeNormalization;

/// What a word names: a heading a run is asked for, or the label a line of the impact opens
/// with (`InvestigationReportTerm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Term {
    Summary,
    Impact,
    RootCause,
    Evidence,
    RuledOut,
    NextSteps,
    Users,
    Services,
    Slos,
}

impl Term {
    /// Every term: the headings in the order an investigation is asked for them, then the
    /// impact's labels.
    pub(super) const ALL: [Self; 9] = [
        Self::Summary,
        Self::Impact,
        Self::RootCause,
        Self::Evidence,
        Self::RuledOut,
        Self::NextSteps,
        Self::Users,
        Self::Services,
        Self::Slos,
    ];

    /// Whether it is the label of a line of the impact, and no heading.
    pub(super) fn is_impact_label(self) -> bool {
        matches!(self, Self::Users | Self::Services | Self::Slos)
    }
}

/// A language's word for each term: what a run is asked to write.
#[derive(Debug, Clone, Copy)]
pub(super) struct Words {
    summary: &'static str,
    impact: &'static str,
    root_cause: &'static str,
    evidence: &'static str,
    ruled_out: &'static str,
    next_steps: &'static str,
    users: &'static str,
    services: &'static str,
    slos: &'static str,
}

impl Words {
    pub(super) fn of(&self, term: Term) -> &'static str {
        match term {
            Term::Summary => self.summary,
            Term::Impact => self.impact,
            Term::RootCause => self.root_cause,
            Term::Evidence => self.evidence,
            Term::RuledOut => self.ruled_out,
            Term::NextSteps => self.next_steps,
            Term::Users => self.users,
            Term::Services => self.services,
            Term::Slos => self.slos,
        }
    }
}

/// Other words a model writes for a term, read as the term too.
type OtherWords = &'static [(Term, &'static [&'static str])];

/// A language of the Dashboard (`InvestigationReportLanguage`).
#[derive(Debug)]
pub(super) struct Language {
    /// Its name in English, then its own (`DashboardLanguage`).
    pub(super) name: &'static str,
    pub(super) words: Words,
    pub(super) other_words: OtherWords,
}

impl Language {
    /// Every word it writes for a term: the one a run is told, then the others.
    pub(super) fn words_for(&self, term: Term) -> impl Iterator<Item = &'static str> + '_ {
        std::iter::once(self.words.of(term)).chain(
            self.other_words
                .iter()
                .filter(move |(of, _)| *of == term)
                .flat_map(|(_, words)| words.iter().copied()),
        )
    }
}

/// The words an investigation is asked for in English, which the parser reads with its own
/// English words besides ([`super::labels`]).
pub(super) const ENGLISH: Words = Words {
    summary: "Summary",
    impact: "Impact",
    root_cause: "Most likely root cause",
    evidence: "Evidence",
    ruled_out: "Ruled out",
    next_steps: "Suggested next steps",
    users: "Users",
    services: "Services",
    slos: "SLOs",
};

/// Every other language of the Dashboard, in its order.
pub(super) const LANGUAGES: [Language; 17] = [
    Language {
        name: "German, Deutsch",
        words: Words {
            summary: "Zusammenfassung",
            impact: "Auswirkungen",
            root_cause: "Wahrscheinlichste Grundursache",
            evidence: "Belege",
            ruled_out: "Ausgeschlossene Ursachen",
            next_steps: "Vorgeschlagene nächste Schritte",
            users: "Benutzer",
            services: "Dienste",
            slos: "SLOs",
        },
        other_words: &[
            (Term::Summary, &["Kurzfassung"]),
            (Term::Impact, &["Auswirkung"]),
            (
                Term::RootCause,
                &[
                    "Grundursache",
                    "Wahrscheinliche Grundursache",
                    "Wahrscheinlichste Ursache",
                    "Ursache",
                ],
            ),
            (Term::Evidence, &["Beweise", "Nachweise"]),
            (Term::RuledOut, &["Ausgeschlossen"]),
            (
                Term::NextSteps,
                &["Nächste Schritte", "Empfohlene nächste Schritte"],
            ),
            (Term::Users, &["Nutzer"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "French, Français",
        words: Words {
            summary: "Résumé",
            impact: "Impact",
            root_cause: "Cause racine la plus probable",
            evidence: "Preuves",
            ruled_out: "Causes écartées",
            next_steps: "Prochaines étapes suggérées",
            users: "Utilisateurs",
            services: "Services",
            slos: "SLOs",
        },
        other_words: &[
            (Term::Summary, &["Synthèse"]),
            (Term::RootCause, &["Cause racine", "Cause racine probable"]),
            (Term::Evidence, &["Éléments de preuve"]),
            (Term::RuledOut, &["Écartées", "Hypothèses écartées"]),
            (Term::NextSteps, &["Prochaines étapes", "Étapes suivantes"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Spanish, Español",
        words: Words {
            summary: "Resumen",
            impact: "Impacto",
            root_cause: "Causa raíz más probable",
            evidence: "Evidencias",
            ruled_out: "Causas descartadas",
            next_steps: "Próximos pasos sugeridos",
            users: "Usuarios",
            services: "Servicios",
            slos: "SLO",
        },
        other_words: &[
            (Term::RootCause, &["Causa raíz", "Causa raíz probable"]),
            (Term::Evidence, &["Evidencia", "Pruebas"]),
            (Term::RuledOut, &["Descartadas", "Hipótesis descartadas"]),
            (Term::NextSteps, &["Próximos pasos", "Siguientes pasos"]),
            (Term::Slos, &["SLOs"]),
        ],
    },
    Language {
        name: "Italian, Italiano",
        words: Words {
            summary: "Riepilogo",
            impact: "Impatto",
            root_cause: "Causa principale più probabile",
            evidence: "Prove",
            ruled_out: "Cause scartate",
            next_steps: "Prossimi passi suggeriti",
            users: "Utenti",
            services: "Servizi",
            slos: "SLOs",
        },
        other_words: &[
            (Term::Summary, &["Sintesi", "Riassunto"]),
            (
                Term::RootCause,
                &[
                    "Causa principale",
                    "Causa principale probabile",
                    "Causa radice",
                ],
            ),
            (Term::Evidence, &["Evidenze"]),
            (Term::RuledOut, &["Cause escluse", "Escluse"]),
            (Term::NextSteps, &["Prossimi passi", "Passi successivi"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Portuguese, Português",
        words: Words {
            summary: "Resumo",
            impact: "Impacto",
            root_cause: "Causa raiz mais provável",
            evidence: "Evidências",
            ruled_out: "Causas descartadas",
            next_steps: "Próximos passos sugeridos",
            users: "Usuários",
            services: "Serviços",
            slos: "SLOs",
        },
        other_words: &[
            (Term::RootCause, &["Causa raiz", "Causa raiz provável"]),
            (Term::Evidence, &["Evidência", "Provas"]),
            (Term::RuledOut, &["Descartadas", "Hipóteses descartadas"]),
            (Term::NextSteps, &["Próximos passos", "Próximas etapas"]),
            (Term::Users, &["Utilizadores"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Dutch, Nederlands",
        words: Words {
            summary: "Samenvatting",
            impact: "Impact",
            root_cause: "Meest waarschijnlijke hoofdoorzaak",
            evidence: "Bewijs",
            ruled_out: "Uitgesloten oorzaken",
            next_steps: "Voorgestelde volgende stappen",
            users: "Gebruikers",
            services: "Services",
            slos: "SLOs",
        },
        other_words: &[
            (
                Term::RootCause,
                &["Hoofdoorzaak", "Waarschijnlijke hoofdoorzaak"],
            ),
            (Term::Evidence, &["Bewijzen", "Bewijsmateriaal"]),
            (Term::RuledOut, &["Uitgesloten"]),
            (Term::NextSteps, &["Volgende stappen"]),
            (Term::Services, &["Diensten"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Danish, Dansk",
        words: Words {
            summary: "Oversigt",
            impact: "Påvirkning",
            root_cause: "Mest sandsynlige grundårsag",
            evidence: "Beviser",
            ruled_out: "Udelukkede årsager",
            next_steps: "Foreslåede næste trin",
            users: "Brugere",
            services: "Tjenester",
            slos: "SLOs",
        },
        other_words: &[
            (Term::Summary, &["Resumé", "Opsummering"]),
            (Term::RootCause, &["Grundårsag", "Sandsynlig grundårsag"]),
            (Term::Evidence, &["Bevis"]),
            (Term::RuledOut, &["Udelukket"]),
            (Term::NextSteps, &["Næste trin"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Norwegian, Norsk",
        words: Words {
            summary: "Sammendrag",
            impact: "Påvirkning",
            root_cause: "Mest sannsynlige rotårsak",
            evidence: "Bevis",
            ruled_out: "Utelukkede årsaker",
            next_steps: "Foreslåtte neste steg",
            users: "Brukere",
            services: "Tjenester",
            slos: "SLOs",
        },
        other_words: &[
            (Term::Summary, &["Oppsummering"]),
            (
                Term::RootCause,
                &[
                    "Rotårsak",
                    "Sannsynlig rotårsak",
                    "Mest sannsynlig rotårsak",
                ],
            ),
            (Term::RuledOut, &["Utelukket"]),
            (Term::NextSteps, &["Neste steg"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Swedish, Svenska",
        words: Words {
            summary: "Sammanfattning",
            impact: "Påverkan",
            root_cause: "Mest trolig rotorsak",
            evidence: "Bevis",
            ruled_out: "Uteslutna orsaker",
            next_steps: "Föreslagna nästa steg",
            users: "Användare",
            services: "Tjänster",
            slos: "SLOs",
        },
        other_words: &[
            (
                Term::RootCause,
                &["Rotorsak", "Trolig rotorsak", "Troligaste rotorsak"],
            ),
            (Term::RuledOut, &["Uteslutet", "Uteslutna"]),
            (Term::NextSteps, &["Nästa steg"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Russian, Русский",
        words: Words {
            summary: "Сводка",
            impact: "Последствия",
            root_cause: "Наиболее вероятная корневая причина",
            evidence: "Доказательства",
            ruled_out: "Исключённые причины",
            next_steps: "Предлагаемые следующие шаги",
            users: "Пользователи",
            services: "Службы",
            slos: "SLOs",
        },
        other_words: &[
            (Term::Summary, &["Резюме", "Итог", "Итоги", "Кратко"]),
            (Term::Impact, &["Влияние"]),
            (
                Term::RootCause,
                &[
                    "Корневая причина",
                    "Вероятная корневая причина",
                    "Первопричина",
                ],
            ),
            (Term::Evidence, &["Свидетельства"]),
            (Term::RuledOut, &["Исключено", "Исключённые гипотезы"]),
            (
                Term::NextSteps,
                &["Следующие шаги", "Рекомендуемые следующие шаги"],
            ),
            (Term::Services, &["Сервисы"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Japanese, 日本語",
        words: Words {
            summary: "概要",
            impact: "影響",
            root_cause: "最も可能性の高い根本原因",
            evidence: "証拠",
            ruled_out: "除外した原因",
            next_steps: "推奨される次のステップ",
            users: "ユーザー",
            services: "サービス",
            slos: "SLO",
        },
        other_words: &[
            (Term::Summary, &["要約", "サマリー"]),
            (Term::Impact, &["影響範囲"]),
            (
                Term::RootCause,
                &[
                    "根本原因",
                    "考えられる根本原因",
                    "最も考えられる根本原因",
                    "推定される根本原因",
                ],
            ),
            (Term::Evidence, &["根拠"]),
            (Term::RuledOut, &["除外された原因", "除外"]),
            (
                Term::NextSteps,
                &["次のステップ", "推奨する次のステップ", "推奨対応"],
            ),
            (Term::Users, &["利用者"]),
            (Term::Slos, &["SLOs"]),
        ],
    },
    Language {
        name: "Korean, 한국어",
        words: Words {
            summary: "요약",
            impact: "영향",
            root_cause: "가장 가능성 높은 근본 원인",
            evidence: "증거",
            ruled_out: "제외한 원인",
            next_steps: "제안된 다음 단계",
            users: "사용자",
            services: "서비스",
            slos: "SLOs",
        },
        other_words: &[
            (Term::Impact, &["영향 범위"]),
            (
                Term::RootCause,
                &[
                    "근본 원인",
                    "가능성 높은 근본 원인",
                    "가장 가능성이 높은 근본 원인",
                ],
            ),
            (Term::Evidence, &["근거"]),
            (Term::RuledOut, &["제외된 원인", "배제된 원인"]),
            (Term::NextSteps, &["다음 단계", "권장 다음 단계"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Chinese (Simplified), 简体中文",
        words: Words {
            summary: "摘要",
            impact: "影响",
            root_cause: "最可能的根本原因",
            evidence: "证据",
            ruled_out: "已排除的原因",
            next_steps: "建议的后续步骤",
            users: "用户",
            services: "服务",
            slos: "SLOs",
        },
        other_words: &[
            (Term::Summary, &["总结", "概要", "概述"]),
            (Term::Impact, &["影响范围"]),
            (
                Term::RootCause,
                &["根本原因", "可能的根本原因", "最可能的根因", "根因"],
            ),
            (Term::Evidence, &["依据"]),
            (Term::RuledOut, &["已排除", "排除的原因"]),
            (
                Term::NextSteps,
                &["后续步骤", "建议的下一步", "下一步", "建议措施"],
            ),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Chinese (Traditional), 繁體中文",
        words: Words {
            summary: "摘要",
            impact: "影響",
            root_cause: "最可能的根本原因",
            evidence: "證據",
            ruled_out: "已排除的原因",
            next_steps: "建議的後續步驟",
            users: "使用者",
            services: "服務",
            slos: "SLOs",
        },
        other_words: &[
            (Term::Summary, &["總結", "概要", "概述"]),
            (Term::Impact, &["影響範圍"]),
            (
                Term::RootCause,
                &["根本原因", "可能的根本原因", "最可能的根因", "根因"],
            ),
            (Term::Evidence, &["依據"]),
            (Term::RuledOut, &["已排除", "排除的原因"]),
            (
                Term::NextSteps,
                &["後續步驟", "建議的下一步", "下一步", "建議措施"],
            ),
            (Term::Users, &["用戶"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Hindi, हिन्दी",
        words: Words {
            summary: "सारांश",
            impact: "प्रभाव",
            root_cause: "सबसे संभावित मूल कारण",
            evidence: "साक्ष्य",
            ruled_out: "खारिज किए गए कारण",
            next_steps: "सुझाए गए अगले कदम",
            users: "उपयोगकर्ता",
            services: "सेवाएं",
            slos: "SLOs",
        },
        other_words: &[
            (Term::RootCause, &["मूल कारण", "संभावित मूल कारण"]),
            (Term::Evidence, &["सबूत", "प्रमाण"]),
            (Term::RuledOut, &["ख़ारिज किए गए कारण", "खारिज किए गए"]),
            (Term::NextSteps, &["अगले कदम", "सुझाए गए अगले क़दम"]),
            (Term::Services, &["सेवाएँ"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Persian, فارسی",
        words: Words {
            summary: "خلاصه",
            impact: "تأثیر",
            root_cause: "محتمل\u{200C}ترین علت ریشه\u{200C}ای",
            evidence: "شواهد",
            ruled_out: "علت\u{200C}های ردشده",
            next_steps: "گام\u{200C}های بعدی پیشنهادی",
            users: "کاربران",
            services: "سرویس\u{200C}ها",
            slos: "SLOs",
        },
        other_words: &[
            (Term::Summary, &["جمع\u{200C}بندی"]),
            (Term::Impact, &["اثرات"]),
            (
                Term::RootCause,
                &["علت ریشه\u{200C}ای", "علت ریشه\u{200C}ای محتمل"],
            ),
            (Term::RuledOut, &["موارد ردشده", "فرضیه\u{200C}های ردشده"]),
            (
                Term::NextSteps,
                &["گام\u{200C}های بعدی", "اقدامات پیشنهادی"],
            ),
            (Term::Services, &["خدمات"]),
            (Term::Slos, &["SLO"]),
        ],
    },
    Language {
        name: "Arabic, العربية",
        words: Words {
            summary: "الملخص",
            impact: "التأثير",
            root_cause: "السبب الجذري الأكثر احتمالًا",
            evidence: "الأدلة",
            ruled_out: "الأسباب المستبعدة",
            next_steps: "الخطوات التالية المقترحة",
            users: "المستخدمون",
            services: "الخدمات",
            slos: "أهداف SLO",
        },
        other_words: &[
            (Term::Summary, &["ملخص"]),
            (Term::Impact, &["الأثر", "تأثير"]),
            (Term::RootCause, &["السبب الجذري", "السبب الجذري المحتمل"]),
            (Term::Evidence, &["أدلة"]),
            (Term::RuledOut, &["المستبعد", "الأسباب التي تم استبعادها"]),
            (Term::NextSteps, &["الخطوات التالية", "الخطوات المقترحة"]),
            (Term::Users, &["المستخدمين"]),
            (Term::Services, &["خدمات"]),
            (Term::Slos, &["SLOs", "SLO"]),
        ],
    },
];

/// Longer text than this is no word: a label is looked up, a paragraph is not.
const MAX_WORD_CHARS: usize = 200;

/// What a word is looked up by, in any language (`getInvestigationReportWordKey`): in its
/// compatibility form (a full-width letter is the plain one), in lower case, without white space
/// (Korean spaces its words as a writer likes) and without the joiners, stretches and vowel marks
/// a writer may leave out, letters that are written two ways read as one. `None` for no word.
fn key_of(text: &str) -> Option<String> {
    if text.chars().nth(MAX_WORD_CHARS).is_some() {
        return None;
    }
    let plain: String = text.nfkc().collect();
    let key: String = plain
        .to_lowercase()
        .chars()
        .filter(|letter| !letter.is_whitespace() && !is_left_out(*letter))
        .map(as_one_letter)
        .collect();
    (!key.is_empty()).then_some(key)
}

/// The joiners Persian writes inside a word, the word joiner, the byte order mark, and the stretch
/// and the vowel marks of the Arabic script.
fn is_left_out(letter: char) -> bool {
    matches!(
        letter,
        '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{0640}' | '\u{064B}'
            ..='\u{065F}' | '\u{0670}'
    )
}

/// Russian "ё" as "е", an alef with a hamza or a madda as a bare one, and the Arabic yeh and kaf
/// as the Persian ones.
fn as_one_letter(letter: char) -> char {
    match letter {
        '\u{0451}' => '\u{0435}',
        '\u{0622}' | '\u{0623}' | '\u{0625}' | '\u{0671}' => '\u{0627}',
        '\u{064A}' | '\u{0649}' => '\u{06CC}',
        '\u{0643}' => '\u{06A9}',
        other => other,
    }
}

/// The term each word of [`LANGUAGES`] names, by its key.
static TERMS: LazyLock<HashMap<String, Term>> = LazyLock::new(|| {
    let mut terms = HashMap::new();
    for language in &LANGUAGES {
        for term in Term::ALL {
            for key in language.words_for(term).filter_map(key_of) {
                terms.entry(key).or_insert(term);
            }
        }
    }
    terms
});

/// The term a heading or a label of a language other than English names
/// (`readTranslatedReportTerm`): "摘要" and "Zusammenfassung" are the summary. The text is the
/// label alone, without its marks, its colon and what stands in brackets behind it.
pub(super) fn translated_term(label: &str) -> Option<Term> {
    TERMS.get(&key_of(label)?).copied()
}

#[cfg(test)]
#[path = "languages_tests.rs"]
mod tests;

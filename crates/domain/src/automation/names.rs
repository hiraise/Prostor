//! Whether two names name one thing when a rule meets a project (AUT-018): the same text —
//! case-insensitive in any script, not the Latin one alone — or one name in each of the
//! instance's languages. Every shipped name is in the table, taken from the seeds it is created
//! by, so a rule may name a shipped field, value or link direction in either language and the
//! built-in sets run in a project of either language without a translation of their own:
//! `Fixed` finds «Исправлена», `blocks` finds «блокирует», `Stage` finds «Этап». A name of the
//! project's own matches only itself.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::fields::builtin::{BuiltinField, SharedSet};
use crate::fields::templates::{SetChoice, TemplateFieldRef, fields_of};
use crate::links::BuiltinType;
use crate::projects::Template;

/// The names the shipped sets ask for that no seed ships: a thing's name in each language.
/// The timer's field, its values and the start moment are the two timer sets' (step 2.4, §13).
const SET_NAMES: &[(&str, &str)] = &[
    ("Pending verification", "На проверке"),
    ("Never", "Никогда"),
    ("Timer", "Таймер"),
    ("Start", "Старт"),
    ("Stop", "Стоп"),
    ("Timer time", "Начало отсчёта"),
];

/// Every shipped name: the folded spelling with its twins, and the pair itself as the seeds
/// spell it.
struct Table {
    twins: HashMap<String, Vec<String>>,
    pairs: HashMap<String, (String, String)>,
}

/// Whether `a` and `b` name one thing: the same text, or a shipped name in the other language.
pub fn same(a: &str, b: &str) -> bool {
    let (a, b) = (fold(a), fold(b));
    a == b
        || table()
            .twins
            .get(a.as_str())
            .is_some_and(|others| others.contains(&b))
}

/// Whether `a` and `b` name one thing of the project's own — a field, a value, a tag, a role
/// or a list it created itself: the same text in any script, trimmed and folded by Unicode,
/// with no twins. [`same`] is for a shipped name, which also finds its other language.
pub fn eq_own(a: &str, b: &str) -> bool {
    fold(a) == fold(b)
}

/// Whether the table knows the name — it is a shipped one, in either language.
pub fn known(name: &str) -> bool {
    table().pairs.contains_key(fold(name).as_str())
}

/// The same shipped name in the other language, as the seeds spell it: `Fixed` gives
/// «Исправлена», «Исправлена» gives `Fixed`. `None` for a name of the project's own.
pub fn other(name: &str) -> Option<&str> {
    let folded = fold(name);
    let (en, ru) = table().pairs.get(folded.as_str())?;
    Some(if folded == fold(en) { ru } else { en }.as_str())
}

/// The name as the instance spells it in its language: a shipped name has one in each; a name
/// of the project's own stays as it is. `language` is the `system_language` setting's code.
pub fn in_language(name: &str, language: &str) -> String {
    match table().pairs.get(fold(name).as_str()) {
        Some((_, ru)) if language == "ru" => ru.clone(),
        Some((en, _)) => en.clone(),
        None => name.trim().to_owned(),
    }
}

fn fold(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The names the seeds ship, built once.
fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Table {
            twins: HashMap::new(),
            pairs: HashMap::new(),
        };
        for field in BuiltinField::ALL {
            let seed = field.seed();
            table.pair(seed.name.en, seed.name.ru);
        }
        for set in SharedSet::ALL {
            let seed = set.seed();
            table.pair(seed.name.en, seed.name.ru);
            for value in seed.values {
                table.pair(value.name.en, value.name.ru);
            }
        }
        for template in [Template::Scrum, Template::Kanban] {
            for field in fields_of(template).into_iter().flatten() {
                if let TemplateFieldRef::Named(new) = &field.field {
                    table.pair(new.name.en, new.name.ru);
                }
                if let SetChoice::Values(seed) = field.set {
                    for value in seed.values {
                        table.pair(value.name.en, value.name.ru);
                    }
                }
            }
        }
        for kind in BuiltinType::ALL {
            let seed = kind.seed();
            table.pair(seed.name.en, seed.name.ru);
            table.pair(seed.source.en, seed.source.ru);
            if let Some(target) = seed.target {
                table.pair(target.en, target.ru);
            }
        }
        for (en, ru) in SET_NAMES {
            table.pair(en, ru);
        }
        table
    })
}

impl Table {
    /// Two names of one thing: each finds the other, and either spelling answers the pair.
    fn pair(&mut self, left: &str, right: &str) {
        let (folded_left, folded_right) = (fold(left), fold(right));
        if folded_left == folded_right {
            return;
        }
        let known = self.twins.entry(folded_left.clone()).or_default();
        if !known.contains(&folded_right) {
            known.push(folded_right.clone());
        }
        self.twins
            .entry(folded_right.clone())
            .or_default()
            .push(folded_left.clone());
        let pair = (left.trim().to_owned(), right.trim().to_owned());
        self.pairs.insert(folded_left, pair.clone());
        self.pairs.insert(folded_right, pair);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shipped_name_finds_its_twin() {
        for (ours, theirs) in [
            ("Fixed", "исправлена"),
            ("Исправлена", "fixed"),
            ("Won’t fix", "Не будет исправлена"),
            ("Blocking", "БЛОКИРУЮЩИЙ"),
            ("Due date", "Срок"),
            ("Stage", "этап"),
            ("Ready to pull", "Можно брать"),
            ("blocks", "блокирует"),
            ("blocked by", "Заблокирована"),
            ("related to", "связана с"),
            ("child of", "подзадача для"),
            ("Pending verification", "На проверке"),
            ("Never", "Никогда"),
            ("Timer", "ТАЙМЕР"),
            ("Start", "старт"),
            ("Stop", "Стоп"),
            ("Timer time", "начало отсчёта"),
        ] {
            assert!(same(ours, theirs), "{ours} should find {theirs}");
            assert!(same(theirs, ours), "{theirs} should find {ours}");
        }
    }

    #[test]
    fn a_name_of_its_own_stays_its_own() {
        assert!(!same("Fixed", "Verified"));
        assert!(!same("Fixed", "Done"));
        assert!(!same("blocks", "blocked by"));
        assert!(!same("Stage", "State"));
        assert!(!known("Frontend"));
        assert!(!known("Ядро"));
        // The same text in any script, not the Latin one alone.
        assert!(same("Срочная задача", "срочная ЗАДАЧА"));
        assert!(!known("Срочная задача"));
    }

    #[test]
    fn a_name_of_the_project_s_own_folds_in_any_script() {
        assert!(eq_own("В работе", "  в РАБОТЕ "));
        assert!(eq_own("Frontend", "FRONTEND"));
        assert!(!eq_own("В работе", "Готово"));
        // No twins: a shipped name finds its other language through `same` alone.
        assert!(!eq_own("Fixed", "Исправлена"));
    }

    #[test]
    fn the_other_language_is_answered_as_the_seeds_spell_it() {
        assert_eq!(other("Fixed"), Some("Исправлена"));
        assert_eq!(other("исправлена"), Some("Fixed"));
        assert_eq!(other("Never"), Some("Никогда"));
        assert_eq!(other("Frontend"), None);
        assert_eq!(in_language("Pending verification", "ru"), "На проверке");
        assert_eq!(in_language("Never", "en"), "Never");
        assert_eq!(in_language("Срочная задача", "ru"), "Срочная задача");
    }
}

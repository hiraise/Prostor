//! The lists a time entry may carry (TIME-017…TIME-021): one global catalog of attributes, each
//! with values. Here are the rules of a name, the check that values of one request differ, and
//! the built-in work type with its seed; the store checks that a name is unique.

use crate::accounts::plain_text;
use crate::fields::builtin::Names;
use crate::validation::{Problem, Rejection};

/// The key of the built-in attribute, the type of work (TIME-017). It is never archived, deleted
/// or detached from a project with tracking on.
pub const WORK_TYPE: &str = "work_type";

/// The built-in work type, in our own words.
pub const WORK_TYPE_NAME: Names = Names::new("Work type", "Тип работы");

/// A value the built-in work type starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeededValue {
    pub name: Names,
    /// A color of the value palette of FLD-044.
    pub color: i16,
}

/// The values of the built-in work type, in their order.
pub const WORK_TYPE_VALUES: [SeededValue; 3] = [
    SeededValue {
        name: Names::new("Development", "Разработка"),
        color: 0,
    },
    SeededValue {
        name: Names::new("Documentation", "Документация"),
        color: 1,
    },
    SeededValue {
        name: Names::new("Testing", "Тестирование"),
        color: 2,
    },
];

/// Longest name of an attribute.
pub const NAME_MAX: usize = 100;

/// Characters an attribute's name cannot contain: they would read as markup or as a path.
const FORBIDDEN: [char; 4] = ['<', '>', '/', ':'];

/// Validates an attribute's name: 1–100 characters, one line, without `< > / :`. Unique in the
/// instance ignoring case, which the store checks.
pub fn attribute_name(raw: &str) -> Result<String, Rejection> {
    let name = plain_text(raw, NAME_MAX, "name")?;
    if name.contains(FORBIDDEN) {
        return Err(Rejection::new(
            Problem::Invalid,
            "name cannot contain < > / :",
        ));
    }
    Ok(name)
}

/// Indexes of the names that repeat an earlier one ignoring case (TIME-019: values of one
/// attribute differ).
pub fn repeated(names: &[String]) -> Vec<usize> {
    let mut seen: Vec<String> = Vec::with_capacity(names.len());
    let mut repeated = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let folded = name.to_lowercase();
        if seen.contains(&folded) {
            repeated.push(index);
        } else {
            seen.push(folded);
        }
    }
    repeated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_019_an_attribute_name_is_one_line_of_1_to_100_characters() {
        assert_eq!(attribute_name("  Overtime "), Ok("Overtime".to_owned()));
        let long = "a".repeat(NAME_MAX);
        assert_eq!(attribute_name(&long), Ok(long.clone()));
        for (raw, problem, message) in [
            ("   ", Problem::Required, "name is required"),
            (
                &"a".repeat(NAME_MAX + 1),
                Problem::TooLong,
                "name is longer than 100 characters",
            ),
            ("Billable<", Problem::Invalid, "name cannot contain < > / :"),
            (">Billable", Problem::Invalid, "name cannot contain < > / :"),
            ("R&D/QA", Problem::Invalid, "name cannot contain < > / :"),
            (
                "Cost: extra",
                Problem::Invalid,
                "name cannot contain < > / :",
            ),
            (
                "Bill\nable",
                Problem::Invalid,
                "name cannot contain line breaks or control characters",
            ),
        ] {
            let found = attribute_name(raw).unwrap_err();
            assert_eq!(
                (found.problem, found.message.as_str()),
                (problem, message),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn time_019_values_of_one_attribute_differ_ignoring_case() {
        // The names are trimmed by their rule before they come here.
        assert!(repeated(&["a".to_owned(), "b".to_owned()]).is_empty());
        assert_eq!(
            repeated(&[
                "QA".to_owned(),
                "Dev".to_owned(),
                "qa".to_owned(),
                "QA".to_owned()
            ]),
            [2, 3]
        );
        // Cyrillic folds too.
        assert_eq!(
            repeated(&["Разработка".to_owned(), "РАЗРАБОТКА".to_owned()]),
            [1]
        );
    }

    #[test]
    fn time_017_the_work_type_speaks_both_languages() {
        use crate::settings::Language;

        assert_eq!(WORK_TYPE_NAME.get(Language::En), "Work type");
        assert_eq!(WORK_TYPE_NAME.get(Language::Ru), "Тип работы");
        let names = |language| {
            WORK_TYPE_VALUES
                .iter()
                .map(|value| value.name.get(language))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(Language::En),
            ["Development", "Documentation", "Testing"]
        );
        assert_eq!(
            names(Language::Ru),
            ["Разработка", "Документация", "Тестирование"]
        );
        // Every value has its own color of the palette.
        let mut colors = WORK_TYPE_VALUES
            .iter()
            .map(|value| value.color)
            .collect::<Vec<_>>();
        colors.sort_unstable();
        assert_eq!(colors, [0, 1, 2]);
        assert!(attribute_name(WORK_TYPE_NAME.get(Language::Ru)).is_ok());
    }
}

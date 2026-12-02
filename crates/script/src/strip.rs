//! TypeScript stripping (D-010): erasable syntax only, erased spans replaced by spaces, so the
//! stripped text keeps the author's line and column layout and every later error — the
//! stripper's own diagnostics, QuickJS's syntax errors, runtime exceptions — names the line of
//! the text the author wrote. Plain JavaScript makes no edits and comes back unchanged; `enum`
//! and other non-erasable constructs are refused with a diagnostic (use plain objects).

use std::borrow::Cow;

use swc_next_type_strip::{Diagnostic, Lang, Options, SourceType, StripResult, strip_types};

/// The outcome of stripping one module: the text QuickJS should load and the problems found in
/// the author's text, each with its line.
pub struct Stripped {
    pub text: String,
    pub problems: Vec<(super::Line, String)>,
}

/// Strips one module's text. The pass runs as TypeScript; JavaScript is the subset that makes no
/// edits and is returned as-is, so plain JavaScript modules keep their exact bytes.
pub fn strip(source: &str) -> Stripped {
    let result: StripResult<'_> = strip_types(
        source,
        Options {
            source_type: SourceType::Module,
            lang: Lang::Ts,
        },
    );
    let text = match result.code {
        // Borrowed means untouched: plain JavaScript, the pass skipped (§4).
        Cow::Borrowed(_) => source.to_owned(),
        Cow::Owned(stripped) => stripped,
    };
    let problems = result
        .diagnostics
        .into_iter()
        .filter(|diagnostic| diagnostic.severity == swc_next_type_strip::Severity::Error)
        .map(|diagnostic| {
            let line = line_of(source, diagnostic.span.start);
            (line, plain(&diagnostic))
        })
        .collect();
    Stripped { text, problems }
}

/// The diagnostic's message without the crate's prefix (`SyntaxError: …`), which would name a
/// TypeScript option the author never chose.
fn plain(diagnostic: &Diagnostic) -> String {
    let message = diagnostic.message.as_ref();
    let stripped = message
        .split_once(": ")
        .map_or(message, |(_, rest)| rest)
        .to_owned();
    match &diagnostic.help {
        Some(help) => format!("{stripped} ({help})"),
        None => stripped,
    }
}

/// The 1-based line of a UTF-16 offset in `source`: the stripper's spans are UTF-16 code units.
fn line_of(source: &str, offset: u32) -> super::Line {
    let mut units = 0u32;
    for (index, character) in source.char_indices() {
        if units >= offset {
            return source[..index].matches('\n').count() as super::Line + 1;
        }
        units += character.len_utf16() as u32;
    }
    source.matches('\n').count() as super::Line + 1
}

#[cfg(test)]
mod tests {
    use super::strip;

    #[test]
    fn types_go_and_lines_stay() {
        let text = "const a: number = 1;\nlet b = a as string;\ninterface P { x: number }\n";
        let stripped = strip(text);
        assert!(stripped.problems.is_empty());
        assert_eq!(
            stripped.text.matches('\n').count(),
            text.matches('\n').count()
        );
        assert!(!stripped.text.contains("number"));
        assert!(!stripped.text.contains("interface"));
    }

    #[test]
    fn plain_javascript_comes_back_untouched() {
        let text = "export const one = 1;\n";
        assert_eq!(strip(text).text, text);
    }

    #[test]
    fn an_enum_is_refused_with_its_line() {
        let text = "const one = 1;\nenum Kind { A }\n";
        let stripped = strip(text);
        assert_eq!(stripped.problems.len(), 1);
        assert_eq!(stripped.problems[0].0, 2);
        assert!(stripped.problems[0].1.contains("erasableSyntaxOnly"));
    }

    #[test]
    fn a_broken_type_carries_its_line() {
        let text = "const a: = 1;\n";
        let stripped = strip(text);
        assert_eq!(stripped.problems[0].0, 1);
    }
}

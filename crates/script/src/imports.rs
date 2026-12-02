//! What a module imports, read off the stripped text with a small token scan (§4): relative
//! names resolve inside the package, `prostor` names to the script API, everything else is
//! refused. The scan exists for the checks that need the graph before evaluation — the import
//! cycle check (AUT-014) and a missing-module problem that names the import's line; QuickJS
//! itself is the final judge of the syntax.

use crate::Line;

/// One import statement: the specifier as written and its line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub specifier: String,
    pub line: Line,
}

/// All static imports of a stripped module, plus dynamic ones (which are refused: the runtime is
/// synchronous).
pub fn scan(text: &str) -> (Vec<Import>, Vec<(Line, String)>) {
    Scanner::new(text).scan()
}

/// Where a specifier points.
pub enum Target {
    /// A module of the same package, by name.
    Package(String),
    /// A script API module (`prostor…`); only the root exists in this part.
    ScriptApi,
    /// Not loadable, with the reason.
    Invalid(&'static str),
}

/// `./helper`, `./helper.js` → `helper`; `prostor` and `prostor/…` stay; anything else is
/// refused — the package is a flat name space and the host modules are the only escape.
pub fn resolve(specifier: &str) -> Target {
    if let Some(name) = specifier.strip_prefix("./") {
        if name.is_empty() || name.contains('/') {
            return Target::Invalid("the package is flat: import a module by './name'");
        }
        return Target::Package(
            name.strip_suffix(".js")
                .or_else(|| name.strip_suffix(".mjs"))
                .or_else(|| name.strip_suffix(".ts"))
                .or_else(|| name.strip_suffix(".mts"))
                .unwrap_or(name)
                .to_owned(),
        );
    }
    if specifier == "prostor" || specifier.starts_with("prostor/") {
        return Target::ScriptApi;
    }
    Target::Invalid("imports are relative ('./name') inside the package or begin with 'prostor'")
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token<'a> {
    Word(&'a str),
    String(&'a str),
    Punct(char),
}

struct Scanner<'a> {
    text: &'a str,
    rest: &'a str,
    offset: usize,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            rest: text,
            offset: 0,
        }
    }

    fn line(&self, offset: usize) -> Line {
        self.text[..offset.min(self.text.len())]
            .matches('\n')
            .count() as Line
            + 1
    }

    /// The next token, skipping whitespace and comments.
    fn next(&mut self) -> Option<(Token<'a>, usize)> {
        loop {
            self.skip_whitespace();
            let start = self.offset;
            let first = self.rest.chars().next()?;
            let mut chars = first.len_utf8();
            let token = match first {
                '/' if self.rest[1..].starts_with('/') => {
                    let end = self.rest.find('\n').unwrap_or(self.rest.len());
                    self.advance(end);
                    continue;
                }
                '/' if self.rest[1..].starts_with('*') => {
                    let end = self.rest[2..]
                        .find("*/")
                        .map_or(self.rest.len(), |at| at + 4);
                    self.advance(end);
                    continue;
                }
                '\'' | '"' | '`' => {
                    let body = self.string_body(first)?;
                    self.advance(body.consumed);
                    return Some((Token::String(body.value), start));
                }
                first if first.is_ascii_alphabetic() || first == '_' || first == '$' => {
                    while let Some(next) = self.rest[chars..].chars().next() {
                        if next.is_ascii_alphanumeric() || next == '_' || next == '$' {
                            chars += next.len_utf8();
                        } else {
                            break;
                        }
                    }
                    let word = &self.rest[..chars];
                    self.advance(chars);
                    Token::Word(word)
                }
                first if !first.is_ascii_alphanumeric() && !first.is_whitespace() => {
                    self.advance(chars);
                    Token::Punct(first)
                }
                _ => {
                    self.advance(chars);
                    continue;
                }
            };
            return Some((token, start));
        }
    }

    fn advance(&mut self, bytes: usize) {
        self.rest = &self.rest[bytes..];
        self.offset += bytes;
    }

    fn skip_whitespace(&mut self) {
        let trimmed = self.rest.trim_start();
        self.offset += self.rest.len() - trimmed.len();
        self.rest = trimmed;
    }

    /// The body of a string literal starting at `quote`, handling escapes. Returns the value
    /// without the quotes and how many bytes the whole literal spans.
    fn string_body(&self, quote: char) -> Option<StringBody<'a>> {
        let mut units = quote.len_utf8();
        let mut escaped = false;
        for character in self.rest[units..].chars() {
            units += character.len_utf8();
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == quote {
                return Some(StringBody {
                    value: &self.rest[quote.len_utf8()..units - quote.len_utf8()],
                    consumed: units,
                });
            } else if quote != '`' && character == '\n' {
                return None;
            }
        }
        None
    }

    fn scan(mut self) -> (Vec<Import>, Vec<(Line, String)>) {
        let mut imports: Vec<Import> = Vec::new();
        let mut problems: Vec<(Line, String)> = Vec::new();
        while let Some((token, at)) = self.next() {
            match token {
                Token::Word("import") => match self.next() {
                    Some((Token::Punct('('), _)) => problems.push((
                        self.line(at),
                        "dynamic import is not supported: import what you need at the top"
                            .to_owned(),
                    )),
                    Some((Token::Punct('.'), _)) => {
                        problems.push((self.line(at), "import.meta is not supported".to_owned()));
                    }
                    Some((Token::String(specifier), _)) => imports.push(Import {
                        specifier: specifier.to_owned(),
                        line: self.line(at),
                    }),
                    _ => {
                        if let Some(found) = self.import_from_clause(at) {
                            imports.push(found);
                        }
                    }
                },
                Token::Word("export") => {
                    if let Some(found) = self.import_from_clause(at) {
                        imports.push(found);
                    }
                }
                _ => {}
            }
        }
        (imports, problems)
    }

    /// After `import`/`export`: the clause of an import-for-side-effects or a re-export ends
    /// with `from 'specifier'`. Only clause punctuation may pass before the `from`; a call or
    /// assignment (an `export default stateMachine(…)`, a `from:` property inside it) is not an
    /// import and stops the walk.
    fn import_from_clause(&mut self, at: usize) -> Option<Import> {
        let mut nesting = 0u32;
        while let Some((token, _)) = self.next() {
            match token {
                Token::Word("from") if nesting == 0 => {}
                Token::Word(_) => continue,
                Token::String(specifier) if nesting == 0 => {
                    return Some(Import {
                        specifier: specifier.to_owned(),
                        line: self.line(at),
                    });
                }
                Token::String(_) => continue,
                Token::Punct('{') => {
                    nesting += 1;
                    continue;
                }
                Token::Punct('}') => {
                    nesting = nesting.saturating_sub(1);
                    continue;
                }
                Token::Punct(',') | Token::Punct('*') => continue,
                _ => return None,
            }
            if let Some((Token::String(specifier), _)) = self.next() {
                return Some(Import {
                    specifier: specifier.to_owned(),
                    line: self.line(at),
                });
            }
            return None;
        }
        None
    }
}

struct StringBody<'a> {
    value: &'a str,
    consumed: usize,
}

#[cfg(test)]
mod tests {
    use super::scan;

    fn specifiers(text: &str) -> Vec<String> {
        scan(text)
            .0
            .into_iter()
            .map(|import| import.specifier)
            .collect()
    }

    #[test]
    fn reads_the_import_shapes() {
        assert_eq!(
            specifiers("import { one } from './helper';\n"),
            ["./helper"]
        );
        assert_eq!(specifiers("import * as api from 'prostor';\n"), ["prostor"]);
        assert_eq!(specifiers("import './side';\n"), ["./side"]);
        assert_eq!(
            specifiers("export { one } from './helper';\nexport * from './other';\n"),
            ["./helper", "./other"]
        );
    }

    #[test]
    fn a_from_property_is_not_an_import() {
        assert!(specifiers(
            "import { stateMachine } from 'prostor';\nexport default stateMachine({\n  transitions: [{ from: 'open', to: 'done' }],\n});\n"
        )
        .iter().any(|specifier| specifier == "prostor"));
        assert!(specifiers("const rule = { from: './nowhere' };\n").is_empty());
    }

    #[test]
    fn dynamic_imports_are_refused() {
        let (_, problems) = scan("const later = import('./helper');\n");
        assert_eq!(problems.len(), 1);
        assert!(problems[0].1.contains("dynamic import"));
    }

    #[test]
    fn comments_do_not_confuse_the_scan() {
        assert_eq!(
            specifiers("// import './gone';\nimport { one } /* x */ from './helper';\n"),
            ["./helper"]
        );
    }
}

//! Just enough of the SPDX licence-expression syntax to evaluate what package manifests declare:
//! `MIT`, `MIT OR Apache-2.0`, `(MIT OR Apache-2.0) AND Unicode-3.0`,
//! `Apache-2.0 WITH LLVM-exception`, and the older `MIT/Apache-2.0`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expression {
    /// One licence, including any `WITH` exception, for example `Apache-2.0 WITH LLVM-exception`.
    Licence(String),
    /// Every part applies.
    All(Vec<Expression>),
    /// The user chooses one part.
    Any(Vec<Expression>),
}

impl Expression {
    /// Whether the terms can be met using only licences that `accepted` approves.
    pub fn satisfied_by(&self, accepted: &dyn Fn(&str) -> bool) -> bool {
        match self {
            Expression::Licence(licence) => accepted(licence),
            Expression::All(parts) => parts.iter().all(|part| part.satisfied_by(accepted)),
            Expression::Any(parts) => parts.iter().any(|part| part.satisfied_by(accepted)),
        }
    }
}

pub fn parse(text: &str) -> Result<Expression, String> {
    // Older manifests separate alternatives with a slash.
    let spaced = text.replace('(', " ( ").replace(')', " ) ").replace('/', " OR ");
    let mut parser = Parser {
        tokens: spaced.split_whitespace().collect(),
        position: 0,
    };
    let expression = parser.any()?;
    match parser.peek() {
        None => Ok(expression),
        Some(extra) => Err(format!("unexpected `{extra}` in `{text}`")),
    }
}

struct Parser<'text> {
    tokens: Vec<&'text str>,
    position: usize,
}

impl<'text> Parser<'text> {
    fn peek(&self) -> Option<&'text str> {
        self.tokens.get(self.position).copied()
    }

    fn take(&mut self) -> Option<&'text str> {
        let token = self.peek();
        self.position += 1;
        token
    }

    fn take_if(&mut self, operator: &str) -> bool {
        let matches = self
            .peek()
            .is_some_and(|token| token.eq_ignore_ascii_case(operator));
        if matches {
            self.position += 1;
        }
        matches
    }

    /// `part OR part OR ...`: the loosest binding.
    fn any(&mut self) -> Result<Expression, String> {
        let mut parts = vec![self.all()?];
        while self.take_if("OR") {
            parts.push(self.all()?);
        }
        Ok(collapse(parts, Expression::Any))
    }

    /// `part AND part AND ...`
    fn all(&mut self) -> Result<Expression, String> {
        let mut parts = vec![self.single()?];
        while self.take_if("AND") {
            parts.push(self.single()?);
        }
        Ok(collapse(parts, Expression::All))
    }

    /// A licence with an optional exception, or a parenthesised expression.
    fn single(&mut self) -> Result<Expression, String> {
        match self.take() {
            None => Err("the licence expression ends early".to_owned()),
            Some("(") => {
                let inner = self.any()?;
                if self.take() == Some(")") {
                    Ok(inner)
                } else {
                    Err("a parenthesis is not closed".to_owned())
                }
            }
            Some(token) if is_operator(token) || token == ")" => {
                Err(format!("`{token}` appears where a licence was expected"))
            }
            Some(licence) => {
                if self.take_if("WITH") {
                    match self.take() {
                        Some(exception)
                            if !is_operator(exception) && exception != "(" && exception != ")" =>
                        {
                            Ok(Expression::Licence(format!("{licence} WITH {exception}")))
                        }
                        _ => Err(format!("`{licence} WITH` names no exception")),
                    }
                } else {
                    Ok(Expression::Licence(licence.to_owned()))
                }
            }
        }
    }
}

fn is_operator(token: &str) -> bool {
    ["OR", "AND", "WITH"]
        .iter()
        .any(|operator| token.eq_ignore_ascii_case(operator))
}

fn collapse(mut parts: Vec<Expression>, combine: fn(Vec<Expression>) -> Expression) -> Expression {
    if parts.len() == 1 {
        parts.remove(0)
    } else {
        combine(parts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn licence(name: &str) -> Expression {
        Expression::Licence(name.to_owned())
    }

    fn accepts(expression: &str, accepted: &[&str]) -> bool {
        parse(expression)
            .unwrap()
            .satisfied_by(&|candidate| accepted.contains(&candidate))
    }

    #[test]
    fn reads_the_forms_that_manifests_use() {
        assert_eq!(parse("MIT").unwrap(), licence("MIT"));
        assert_eq!(
            parse("MIT OR Apache-2.0").unwrap(),
            Expression::Any(vec![licence("MIT"), licence("Apache-2.0")])
        );
        assert_eq!(
            parse("MIT/Apache-2.0").unwrap(),
            Expression::Any(vec![licence("MIT"), licence("Apache-2.0")])
        );
        assert_eq!(
            parse("Apache-2.0 / MIT").unwrap(),
            Expression::Any(vec![licence("Apache-2.0"), licence("MIT")])
        );
        assert_eq!(
            parse("(MIT OR Apache-2.0) AND Unicode-3.0").unwrap(),
            Expression::All(vec![
                Expression::Any(vec![licence("MIT"), licence("Apache-2.0")]),
                licence("Unicode-3.0"),
            ])
        );
        assert_eq!(
            parse("Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT").unwrap(),
            Expression::Any(vec![
                licence("Apache-2.0 WITH LLVM-exception"),
                licence("Apache-2.0"),
                licence("MIT"),
            ])
        );
    }

    #[test]
    fn and_binds_tighter_than_or() {
        assert_eq!(
            parse("MIT OR Apache-2.0 AND BSD-3-Clause").unwrap(),
            Expression::Any(vec![
                licence("MIT"),
                Expression::All(vec![licence("Apache-2.0"), licence("BSD-3-Clause")]),
            ])
        );
    }

    #[test]
    fn a_choice_needs_one_accepted_licence_and_a_combination_needs_all() {
        assert!(accepts("MIT OR MPL-2.0", &["MIT"]));
        assert!(accepts("MPL-2.0 OR MIT", &["MIT"]));
        assert!(!accepts("MPL-2.0", &["MIT"]));
        assert!(accepts("BSD-3-Clause AND MIT", &["MIT", "BSD-3-Clause"]));
        assert!(!accepts("BSD-3-Clause AND MIT", &["MIT"]));
        assert!(accepts(
            "(MIT OR Apache-2.0) AND Unicode-3.0",
            &["Apache-2.0", "Unicode-3.0"]
        ));
        assert!(!accepts("(MIT OR Apache-2.0) AND Unicode-3.0", &["MIT"]));
        // An exception is part of the licence name: it has to be accepted as written.
        assert!(!accepts("Apache-2.0 WITH LLVM-exception", &["Apache-2.0"]));
        assert!(accepts(
            "Apache-2.0 WITH LLVM-exception",
            &["Apache-2.0 WITH LLVM-exception"]
        ));
    }

    #[test]
    fn refuses_malformed_expressions() {
        for malformed in [
            "",
            "MIT OR",
            "OR MIT",
            "(MIT",
            "MIT)",
            "MIT Apache-2.0",
            "MIT WITH",
            "MIT WITH OR",
        ] {
            assert!(parse(malformed).is_err(), "{malformed:?}");
        }
    }
}

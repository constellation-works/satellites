//! An ordered rule list, decided by its last matching rule.

use std::path::Path;

use super::glob::Glob;
use crate::error::Result;

/// A rule list compiled once, in rule order.
///
/// Each rule is an absolute path glob, optionally negated with a leading
/// `!`. The last rule that matches a path decides it, so a later rule
/// overrides an earlier one whatever their specificity.
#[derive(Debug, Clone)]
pub struct List<'a> {
    rules: Vec<(&'a str, Glob)>,
}

impl<'a> List<'a> {
    /// Compile `rules`, keeping their order.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Glob`] for the first rule that cannot be translated.
    pub fn compile(rules: &'a [String]) -> Result<Self> {
        let rules = rules
            .iter()
            .map(|rule| Glob::new(rule).map(|glob| (rule.as_str(), glob)))
            .collect::<Result<_>>()?;
        Ok(Self { rules })
    }

    /// Whether the rule that decides `path` allows it. A path no rule
    /// matches is not allowed.
    #[must_use]
    pub fn allows(&self, path: &Path) -> bool {
        self.deciding_rule(path)
            .is_some_and(|rule| !rule.starts_with('!'))
    }

    /// The rule that decides `path`, as the list spells it, if any matches.
    #[must_use]
    pub fn deciding_rule(&self, path: &Path) -> Option<&'a str> {
        self.rules
            .iter()
            .rev()
            .find(|(_, glob)| glob.matches(path))
            .map(|(rule, _)| *rule)
    }
}

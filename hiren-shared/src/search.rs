//! Comparable relevance for desktop names, commands and window titles.
use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};

pub fn name_score(matcher: &SkimMatcherV2, name: &str, folded_query: &str) -> Option<i64> {
    let name = name.to_lowercase();
    if name == folded_query {
        return Some(500);
    }
    if name.starts_with(folded_query) {
        return Some(400);
    }
    if name.contains(folded_query) {
        return Some(300);
    }
    matcher.fuzzy_match(&name, folded_query)
        .filter(|score| *score > 0)
        .map(|score| 100 + score.min(99))
}

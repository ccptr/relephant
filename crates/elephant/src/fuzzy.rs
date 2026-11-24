//! fzf-style matching exposed to providers through `el_host.fuzzy_match`.

use nucleo_matcher::{Config, Matcher, Utf32Str, chars};
use std::cell::RefCell;

thread_local! {
    // Matchers carry a ~135KB scratch slab; keep one per thread.
    static FUZZY: RefCell<Matcher> = RefCell::new(Matcher::new(Config::DEFAULT));
    static EXACT: RefCell<Matcher> = RefCell::new(Matcher::new({
        let mut c = Config::DEFAULT;
        c.ignore_case = false;
        c
    }));
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyMatch {
    /// Raw match score minus the start offset, as elephant's Go host did.
    pub score: i32,
    pub start: i32,
    /// Matched char indices, ascending.
    pub positions: Vec<u32>,
}

/// Match `query` against `target`. Fuzzy matching ignores case and
/// diacritics; `exact` is a case-sensitive substring match. An empty query
/// never matches.
pub fn fuzzy_match(query: &str, target: &str, exact: bool) -> Option<FuzzyMatch> {
    if query.is_empty() || target.is_empty() {
        return None;
    }
    let needle: String = query
        .chars()
        .map(|c| {
            let c = chars::normalize(c);
            if exact { c } else { chars::to_lower_case(c) }
        })
        .collect();
    // Utf32Str::new picks the ASCII representation when possible; nucleo
    // never matches a Unicode needle against an ASCII haystack.
    let (mut hay_buf, mut needle_buf) = (Vec::new(), Vec::new());
    let haystack = Utf32Str::new(target, &mut hay_buf);
    let needle = Utf32Str::new(&needle, &mut needle_buf);
    let mut positions = Vec::new();

    let score = if exact {
        EXACT.with_borrow_mut(|m| m.substring_indices(haystack, needle, &mut positions))
    } else {
        FUZZY.with_borrow_mut(|m| m.fuzzy_indices(haystack, needle, &mut positions))
    }?;

    positions.sort_unstable();
    positions.dedup();
    let start = positions.first().copied().unwrap_or(0) as i32;
    Some(FuzzyMatch {
        score: score as i32 - start,
        start,
        positions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_basics() {
        let m = fuzzy_match("ff", "Firefox", false).unwrap();
        assert_eq!(m.positions, vec![0, 4]);
        assert!(fuzzy_match("xyz", "Firefox", false).is_none());
        assert!(fuzzy_match("", "Firefox", false).is_none());
        // Case and diacritics insensitive.
        assert!(fuzzy_match("CAFE", "café", false).is_some());
    }

    #[test]
    fn prefers_word_starts() {
        let a = fuzzy_match("fire", "Firefox", false).unwrap();
        let b = fuzzy_match("fire", "Campfire", false).unwrap();
        assert!(a.score > b.score, "{a:?} vs {b:?}");
    }

    #[test]
    fn exact_is_case_sensitive_substring() {
        assert!(fuzzy_match("fox", "Firefox", true).is_some());
        assert!(fuzzy_match("Fox", "Firefox", true).is_none());
        assert!(fuzzy_match("ffx", "Firefox", true).is_none());
        assert_eq!(
            fuzzy_match("fox", "Firefox", true).unwrap().positions,
            vec![4, 5, 6]
        );
    }
}

//! A search table's vocabulary, the words it indexes with how many rows have
//! each, as an [`fst::Map`], to find the words a few typos from a query's
//! word without comparing it to every word: a Levenshtein automaton walks
//! the map and visits only the prefixes that can still end within the
//! distance, as Meilisearch and tantivy look up typos.
//!
//! The automaton comes from `levenshtein_automata`'s parametric builder, as
//! tantivy's does: the builder is made once, and each word's automaton is
//! then a few microseconds, where `fst`'s own took about half a millisecond
//! for an eight-letter word at two typos, on every search.

use std::{collections::HashSet, sync::LazyLock};

use fst::{Automaton, IntoStreamer as _, Map, Streamer as _};
use levenshtein_automata::{DFA, Distance, LevenshteinAutomatonBuilder, SINK_STATE};

/// The fewest letters a word has for its typos to be matched. Shorter words
/// are mostly abbreviations ("cs", "ece"), whose one-letter variants are
/// other abbreviations rather than typos.
pub const MIN_TYPO_LETTERS: usize = 4;

/// The fewest letters a word has for two typos to be matched; shorter words
/// match one.
pub const TWO_TYPO_LETTERS: usize = 6;

/// The most typo matches a word expands to, the most common first, so a
/// query's FTS5 terms stay few.
pub const MAX_TYPO_MATCHES: usize = 4;

/// The most Levenshtein edits [`Vocabulary::near`] walks the map within.
const MAX_EDITS: u8 = 2;

/// Builds each word's automaton; making it is the slow part, so it's made
/// once. Without transpositions, so it finds what a Levenshtein automaton
/// does, and [`typos_apart`] decides.
static AUTOMATA: LazyLock<LevenshteinAutomatonBuilder> =
    LazyLock::new(|| LevenshteinAutomatonBuilder::new(MAX_EDITS, false));

/// A word's Levenshtein automaton as an [`fst::Automaton`], to walk a map.
struct Within(DFA);

impl Automaton for Within {
    type State = u32;

    fn start(&self) -> u32 {
        self.0.initial_state()
    }

    fn is_match(&self, state: &u32) -> bool {
        matches!(self.0.distance(*state), Distance::Exact(_))
    }

    fn can_match(&self, state: &u32) -> bool {
        *state != SINK_STATE
    }

    fn accept(&self, state: &u32, byte: u8) -> u32 {
        self.0.transition(*state, byte)
    }
}

/// An indexed word near a query's word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Near {
    /// The indexed word.
    pub word: String,
    /// How many typos apart they are: letters added, removed or changed, or
    /// two neighbors swapped (the Damerau-Levenshtein distance, without
    /// editing a letter twice).
    pub typos: usize,
    /// How many rows have the indexed word.
    pub rows: u64,
}

/// A search table's words, with how many rows have each, and the words
/// that are codes, such as subjects' first words, searched as typed.
pub struct Vocabulary {
    words: Map<Vec<u8>>,
    codes: HashSet<String>,
}

impl Vocabulary {
    /// The vocabulary of `words`, each with how many rows have it, in any
    /// order. A repeated word keeps its first count.
    ///
    /// # Errors
    ///
    /// Returns an error if the map can't be built, which only a bug can
    /// cause, since the words are sorted and deduplicated first.
    pub fn new(mut words: Vec<(String, u64)>) -> Result<Self, fst::Error> {
        words.sort_by(|a, b| a.0.cmp(&b.0));
        words.dedup_by(|a, b| a.0 == b.0);
        Ok(Self {
            words: Map::from_iter(words)?,
            codes: HashSet::new(),
        })
    }

    /// Whether an indexed word is `word` or, if `prefix`, a word some row
    /// has starts with it. A misspelling is often the start of a word only
    /// one long text has, so only counted words make a prefix a word.
    pub fn has(&self, word: &str, prefix: bool) -> bool {
        if self.words.contains_key(word) || !prefix {
            return self.words.contains_key(word);
        }
        let mut stream = self.words.range().ge(word).into_stream();
        while let Some((found, rows)) = stream.next() {
            if !found.starts_with(word.as_bytes()) {
                return false;
            }
            if rows > 0 {
                return true;
            }
        }
        false
    }

    /// The vocabulary with `codes`, words that are codes, such as "comp" of
    /// COMP SCI, which someone types as they are rather than as the start
    /// of a longer word.
    #[must_use]
    pub fn with_codes(self, codes: HashSet<String>) -> Self {
        Self { codes, ..self }
    }

    /// Whether `word`, half-typed, is more likely the start of a longer word
    /// than the word itself: it's no code, and a longer word that starts
    /// with it is in more rows, as "calculus" is than "calc".
    pub fn completes_to_more(&self, word: &str) -> bool {
        if self.codes.contains(word) {
            return false;
        }
        let own = self.words.get(word).unwrap_or(0);
        let mut stream = self.words.range().gt(word).into_stream();
        while let Some((found, rows)) = stream.next() {
            if !found.starts_with(word.as_bytes()) {
                return false;
            }
            if rows > own {
                return true;
            }
        }
        false
    }

    /// The indexed words one typo from `word`, or for a word of
    /// [`TWO_TYPO_LETTERS`] or more, two, that some row has, fewest typos
    /// first: words two
    /// typos away only when none is one away. The most common come first,
    /// at most [`MAX_TYPO_MATCHES`]. Numbers and words under
    /// [`MIN_TYPO_LETTERS`] letters have none, nor has a word no row counts.
    pub fn near(&self, word: &str) -> Vec<Near> {
        let letters = word.chars().count();
        // A word no row counts, as only a description has, is spelled as
        // meant: its typo matches would be other words.
        let uncounted = self.words.get(word) == Some(0);
        if uncounted || letters < MIN_TYPO_LETTERS || word.chars().all(char::is_numeric) {
            return Vec::new();
        }
        let max = if letters >= TWO_TYPO_LETTERS { 2 } else { 1 };
        // Two swapped letters are two Levenshtein edits, so the automaton
        // allows 2 and the exact distance decides.
        let automaton = Within(AUTOMATA.build_dfa(word));
        let mut found = Vec::new();
        let mut stream = self.words.search(automaton).into_stream();
        while let Some((candidate, rows)) = stream.next() {
            let Ok(candidate) = std::str::from_utf8(candidate) else {
                continue;
            };
            let typos = typos_apart(word, candidate);
            // A word no row counts is only a word, never a typo's match.
            if (1..=max).contains(&typos) && rows > 0 {
                found.push(Near {
                    word: candidate.to_owned(),
                    typos,
                    rows,
                });
            }
        }
        let fewest = found.iter().map(|n| n.typos).min().unwrap_or(0);
        found.retain(|n| n.typos == fewest);
        found.sort_by(|a, b| b.rows.cmp(&a.rows).then_with(|| a.word.cmp(&b.word)));
        found.truncate(MAX_TYPO_MATCHES);
        found
    }
}

/// How many typos apart `a` and `b` are: letters added, removed or changed,
/// or two neighbors swapped, each letter edited once (the optimal string
/// alignment distance).
pub fn typos_apart(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    // Three rows of the distance table: two back, one back and this one.
    let mut before: Vec<usize> = Vec::new();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let changed = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (previous[j] + 1)
                .min(row[j - 1] + 1)
                .min(previous[j - 1] + changed);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(before[j - 2] + 1);
            }
            row[j] = best;
        }
        before = std::mem::replace(&mut previous, row);
    }
    previous[b.len()]
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;

    fn vocabulary(words: &[(&str, u64)]) -> Vocabulary {
        Vocabulary::new(words.iter().map(|&(w, n)| (w.to_owned(), n)).collect()).unwrap()
    }

    fn near(vocabulary: &Vocabulary, word: &str) -> Vec<String> {
        vocabulary.near(word).into_iter().map(|n| n.word).collect()
    }

    #[gtest]
    fn finds_each_kind_of_typo() {
        let v = vocabulary(&[
            ("calculus", 50),
            ("calculi", 2),
            ("theatre", 100),
            ("physics", 9),
        ]);
        // Removed, added, changed and swapped letters.
        expect_that!(
            near(&v, "calculs"),
            elements_are![eq("calculus"), eq("calculi")]
        );
        expect_that!(near(&v, "calculuss"), elements_are![eq("calculus")]);
        expect_that!(near(&v, "calcalus"), elements_are![eq("calculus")]);
        expect_that!(near(&v, "calcluus"), elements_are![eq("calculus")]);
        expect_that!(near(&v, "theatrre"), elements_are![eq("theatre")]);
        expect_that!(near(&v, "phsyics"), elements_are![eq("physics")]);
        // A word isn't a typo of itself.
        expect_that!(near(&v, "calculus"), elements_are![eq("calculi")]);
    }

    #[gtest]
    fn allows_two_typos_only_in_long_words() {
        let v = vocabulary(&[("physics", 1), ("chem", 1)]);
        expect_that!(near(&v, "phyzicz"), elements_are![eq("physics")]);
        expect_that!(near(&v, "cxhm"), is_empty());
        expect_that!(near(&v, "chme"), elements_are![eq("chem")]);
    }

    #[gtest]
    fn prefers_fewer_typos_then_common_words() {
        let v = vocabulary(&[
            ("theater", 6),
            ("theatre", 166),
            ("theatres", 2),
            ("other", 9),
        ]);
        // "theatre" and "theatres" are one typo away, the most common first;
        // "theater" is two, so it's left out.
        expect_that!(
            near(&v, "theatrs"),
            elements_are![eq("theatre"), eq("theatres")]
        );
        expect_that!(near(&v, "thaeter"), elements_are![eq("theater")]);
    }

    #[gtest]
    fn never_corrects_numbers_or_short_words() {
        let v = vocabulary(&[("1000", 1), ("100", 1), ("ces", 1), ("cs", 1)]);
        expect_that!(near(&v, "1001"), is_empty());
        expect_that!(near(&v, "ecs"), is_empty());
    }

    #[gtest]
    fn tells_whether_a_half_typed_word_more_likely_starts_a_longer_one() {
        let v = vocabulary(&[
            ("calc", 1),
            ("calculus", 3),
            ("comp", 1),
            ("computer", 3),
            ("art", 5),
            ("arts", 2),
        ]);
        expect_true!(v.completes_to_more("calc"));
        expect_false!(v.completes_to_more("art"));
        expect_false!(v.completes_to_more("calculus"));
        let v = v.with_codes(HashSet::from(["comp".to_owned()]));
        expect_false!(v.completes_to_more("comp"));
    }

    #[gtest]
    fn takes_an_uncounted_word_as_a_word_but_never_a_typo_or_prefix() {
        let v = vocabulary(&[("calculus", 3), ("calculi", 0), ("matlab", 0)]);
        expect_true!(v.has("matlab", false));
        expect_false!(v.has("matl", true));
        expect_that!(near(&v, "calculis"), elements_are![eq("calculus")]);
        expect_that!(near(&v, "calculi"), is_empty());
    }

    #[gtest]
    fn tells_whether_it_has_a_word_or_prefix() {
        let v = vocabulary(&[("calculus", 1), ("chem", 1)]);
        expect_true!(v.has("calc", true));
        expect_false!(v.has("calc", false));
        expect_true!(v.has("chem", false));
        expect_false!(v.has("chemi", true));
    }

    #[gtest]
    fn counts_typos() {
        expect_that!(typos_apart("calculus", "calculus"), eq(0));
        expect_that!(typos_apart("calculs", "calculus"), eq(1));
        expect_that!(typos_apart("calcluus", "calculus"), eq(1));
        expect_that!(typos_apart("cslculis", "calculus"), eq(2));
        expect_that!(typos_apart("", "abc"), eq(3));
    }
}

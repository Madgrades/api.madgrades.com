//! Finding a search table's words one typo from a query's word without
//! comparing it to every word: a deletion index, as SymSpell has.
//!
//! Two words are one typo apart only if deleting at most one letter from
//! each makes them equal: a letter added or removed leaves one word equal to
//! the other less a letter, a letter changed leaves both equal less that
//! position, and two swapped letters leave both equal less the first of
//! them. So the index keeps each word and each of its one-letter deletions,
//! and a query looks up its word and each of its own deletions, then checks
//! the few candidates with [`one_typo_apart`].

use std::{
    hash::{DefaultHasher, Hash as _, Hasher as _},
    iter,
};

use super::one_typo_apart;

/// A vocabulary's words, and its deletion index.
pub struct TypoIndex {
    words: Vec<String>,
    /// The hash of each word, and of it with each letter deleted, with the
    /// word's position in `words`, sorted by hash. Keeping hashes, not the
    /// deleted strings, keeps the index a few MB for the largest vocabulary;
    /// a collision only adds a candidate that the final check drops.
    deletions: Vec<(u64, u32)>,
}

impl TypoIndex {
    /// Indexes `words`, a search table's vocabulary.
    pub fn new(words: Vec<String>) -> Self {
        let mut deletions = Vec::new();
        for (i, word) in words.iter().enumerate() {
            // A vocabulary larger than u32 can't be: the largest has tens of
            // thousands of words. Skip the rest rather than fail search.
            let Ok(i) = u32::try_from(i) else { break };
            deletions.extend(variants(word).map(|hash| (hash, i)));
        }
        deletions.sort_unstable();
        deletions.dedup();
        Self { words, deletions }
    }

    /// The indexed words one typo from `word`, in the vocabulary's order.
    pub fn one_typo_from<'a>(&'a self, word: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        let mut candidates: Vec<u32> = variants(word)
            .flat_map(|hash| {
                let start = self.deletions.partition_point(|&(h, _)| h < hash);
                self.deletions[start..]
                    .iter()
                    .take_while(move |&&(h, _)| h == hash)
                    .map(|&(_, i)| i)
            })
            .collect();
        candidates.sort_unstable();
        candidates.dedup();
        candidates
            .into_iter()
            .filter_map(|i| usize::try_from(i).ok().and_then(|i| self.words.get(i)))
            .map(String::as_str)
            .filter(move |candidate| one_typo_apart(word, candidate))
    }
}

/// The hashes of `word` and of it with each letter deleted.
fn variants(word: &str) -> impl Iterator<Item = u64> + '_ {
    let letters = word.chars().count();
    iter::once(None)
        .chain((0..letters).map(Some))
        .map(move |skip| hash_without(word, skip))
}

/// The hash of `word` with its `skip`th letter deleted, or of all of it,
/// without building the shorter string.
fn hash_without(word: &str, skip: Option<usize>) -> u64 {
    let mut hasher = DefaultHasher::new();
    for (i, c) in word.chars().enumerate() {
        if Some(i) != skip {
            c.hash(&mut hasher);
        }
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;

    fn index(words: &[&str]) -> TypoIndex {
        TypoIndex::new(words.iter().map(|&w| w.to_owned()).collect())
    }

    #[gtest]
    fn finds_each_kind_of_typo() {
        let index = index(&["calculus", "calculi", "cálculo", "physics", "zzz"]);
        let found = |word| index.one_typo_from(word).collect::<Vec<_>>();
        // Removed, added, changed and swapped letters.
        expect_that!(
            found("calculs"),
            elements_are![eq(&"calculus"), eq(&"calculi")]
        );
        expect_that!(found("calculuss"), elements_are![eq(&"calculus")]);
        expect_that!(found("calcalus"), elements_are![eq(&"calculus")]);
        expect_that!(found("calcluus"), elements_are![eq(&"calculus")]);
        expect_that!(
            found("calculu"),
            elements_are![eq(&"calculus"), eq(&"calculi")]
        );
        expect_that!(found("cálculos"), elements_are![eq(&"cálculo")]);
        // A word isn't a typo of itself, and two typos are too many.
        expect_that!(found("calculus"), is_empty());
        expect_that!(found("cslculis"), is_empty());
    }

    #[gtest]
    fn finds_what_comparing_every_word_finds() {
        let words = [
            "abc", "acb", "ab", "abcd", "bac", "xbc", "abcc", "aabc", "cab", "a", "",
        ];
        let index = index(&words);
        for query in ["abc", "abd", "ab", "bca", "aab", "abcdd", "x"] {
            let expected: Vec<&str> = words
                .iter()
                .copied()
                .filter(|w| one_typo_apart(query, w))
                .collect();
            expect_that!(
                index.one_typo_from(query).collect::<Vec<_>>(),
                eq(&expected),
                "{query}"
            );
        }
    }
}

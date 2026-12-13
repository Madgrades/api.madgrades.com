//! A query's tiers: the FTS5 queries for its words as typed and with their
//! typo matches, in the order their matches rank.

use std::iter;

use super::{Query, is_number, join, term, vocabulary::Vocabulary};

/// A query's FTS5 queries: its words' terms joined to match every word,
/// and then with each word's typo matches, and to match any word, and then
/// any with typos. A query of one word has no queries for any word, which
/// would be its queries for every word, and a query without typo matches has
/// no typo queries.
pub(super) struct Match {
    every: String,
    every_typos: Option<String>,
    any: Option<String>,
    any_typos: Option<String>,
    each_typed: Vec<String>,
    each_with_typos: Vec<String>,
}

impl Match {
    pub(super) fn new(query: &Query, vocabulary: &Vocabulary) -> Self {
        // Each word's typo matches, and whether it's an indexed word, or
        // matches none and so must be a typo.
        let words: Vec<(Vec<String>, bool)> = (0..query.words.len())
            .map(|i| {
                let near = vocabulary.near(&query.words[i]);
                let near = near.into_iter().map(|n| n.word).collect();
                (near, query.is_indexed(i, vocabulary))
            })
            .collect();
        // A term with its word's typo matches, which match only whole words:
        // a prefix of a misspelling would match too much.
        let or_near = |term: &String, near: &[String]| {
            if near.is_empty() {
                term.clone()
            } else {
                let typos = near.iter().map(|word| format!("\"{word}\""));
                format!("({})", join(iter::once(term.clone()).chain(typos), " OR "))
            }
        };
        // A word that matches no indexed word must be a typo, so even the
        // queries as typed replace it by its closest typo match, as a word is
        // matched, so "theatrre 100" ranks as "theatre 100" does. The typo
        // queries add its other typo matches, and the other words'.
        let as_typed = |terms: Vec<String>| -> Vec<String> {
            terms
                .into_iter()
                .zip(&words)
                .map(|(typed, (near, indexed))| match near.first() {
                    Some(closest) if !indexed => term(closest, false),
                    _ => typed,
                })
                .collect()
        };
        let has_typos = words
            .iter()
            .any(|(near, indexed)| near.len() > usize::from(!indexed));
        let typo_terms = |terms: &[String]| -> Vec<String> {
            terms
                .iter()
                .zip(&words)
                .map(|(term, (near, indexed))| {
                    let added = if *indexed {
                        &near[..]
                    } else {
                        near.get(1..).unwrap_or_default()
                    };
                    or_near(term, added)
                })
                .collect()
        };
        let with_typos = |terms: &[String], joiner: &str| {
            has_typos.then(|| join(typo_terms(terms).into_iter(), joiner))
        };
        // A half-typed last word that a more common word starts with is
        // matched only as a prefix: whole, it would rank the rows that
        // abbreviate the longer word, such as the short titles with "calc",
        // above those that spell it out, as MATH 221 Calculus and Analytic
        // Geometry 1 does.
        let last = query.last;
        let prefix_only = words[last].1
            && query.words[last].chars().count() >= 3
            && !is_number(&query.words[last])
            && vocabulary.completes_to_more(&query.words[last]);
        let as_prefix = |mut terms: Vec<String>| {
            if prefix_only {
                terms[last] = format!("\"{}\"*", query.words[last]);
            }
            terms
        };
        let every = as_prefix(as_typed(query.every_terms()));
        let any = (query.words.len() > 1).then(|| as_prefix(as_typed(query.any_terms())));
        Self {
            every_typos: with_typos(&every, " AND "),
            any_typos: any.as_deref().and_then(|any| with_typos(any, " OR ")),
            // Counted as the tiers that match some words match them, where a
            // half-typed last word that's a number or short matches whole.
            each_typed: any.clone().unwrap_or_else(|| every.clone()),
            each_with_typos: typo_terms(any.as_deref().unwrap_or(&every)),
            every: join(every.into_iter(), " AND "),
            any: any.map(|any| join(any.into_iter(), " OR ")),
        }
    }

    /// Each word's FTS5 query, as the tier that matches some words as
    /// typed, or with `typos`, matches it, so a match's words can be counted:
    /// a row that tier finds matches each word it has by its query here. The
    /// tier as typed counts words as typed, so a typo match doesn't count:
    /// for "gen ed social", RP & SE 535 has "ed" and "special", a typo of
    /// "social", and would outrank PHYSICS 104 General Physics, which has
    /// only "gen", though both match one word as typed.
    pub(super) fn each_word(&self, typos: bool) -> &[String] {
        if typos {
            &self.each_with_typos
        } else {
            &self.each_typed
        }
    }

    /// The queries in the order their matches rank, those that match every
    /// word first, or only those if not `or_any`. Each matches all the
    /// ones before it but for some words in place of every word.
    pub(super) fn tiers(&self, or_any: bool) -> Vec<&str> {
        self.tagged(or_any)
            .into_iter()
            .map(|(tier, _)| tier)
            .collect()
    }

    /// [`Self::tiers`], each with whether it matches typos.
    fn tagged(&self, or_any: bool) -> Vec<(&str, bool)> {
        let mut tiers = vec![
            (Some(&self.every), false),
            (self.every_typos.as_ref(), true),
        ];
        if or_any {
            tiers.extend([(self.any.as_ref(), false), (self.any_typos.as_ref(), true)]);
        }
        tiers
            .into_iter()
            .filter_map(|(tier, typos)| tier.map(|tier| (tier.as_str(), typos)))
            .collect()
    }

    /// Each tier of a course search as one FTS5 query for a part of its
    /// results: the tier's query `NOT` the earlier tiers', so each course is
    /// in one part, ranked by its own tier's query. `NOT` in the same query,
    /// rather than an SQL condition on another match, keeps each part one
    /// FTS5 lookup. Each comes with whether its tier matches typos.
    pub(super) fn parts(&self) -> Vec<(String, bool)> {
        let tagged = self.tagged(true);
        let tiers: Vec<&str> = tagged.iter().map(|(tier, _)| *tier).collect();
        tagged
            .iter()
            .enumerate()
            .map(|(i, (tier, typos))| {
                // A tier matches the ones before it but for some words in
                // place of every word, so only the last of each kind before
                // it needs leaving out: every word with typos covers every
                // word as typed.
                let before = &tiers[..i];
                let every_before = before.iter().take(self.every_count()).next_back();
                let any_before = before.iter().skip(self.every_count()).next_back();
                let left_out = every_before.into_iter().chain(any_before);
                let part = iter::once(format!("({tier})"))
                    .chain(left_out.map(|t| format!("({t})")))
                    .collect::<Vec<_>>()
                    .join(" NOT ");
                (part, *typos)
            })
            .collect()
    }

    /// How many tiers match every word.
    pub(super) fn every_count(&self) -> usize {
        1 + usize::from(self.every_typos.is_some())
    }
}

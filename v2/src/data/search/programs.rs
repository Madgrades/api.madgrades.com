//! The newest Guide's programs, held in memory once per release, and which
//! ones a search's words name, for the search box's and search page's
//! majors group. There are a few hundred, so they're matched in memory, as
//! the designations are, rather than through an FTS5 table.
//!
//! A typed word names a program when it's a word of the program's name, of
//! its subject's abbreviation or aliases, or of its degree or kind. Its
//! subject is the one whose name is the start of the program's, with the
//! names course search gives it, so "cs" and "comp sci" name Computer
//! Sciences, BS as they name COMP SCI. Its degree and kind are words such as
//! "bs", "bsn", "cert" and "minor". Words match the start of a known word as
//! search's terms do ([`term`](super::term)), and a word that's another but
//! for a plural `s` matches it whole, so "computer science" names Computer
//! Sciences and "stats" names STAT.
//!
//! Every word must name the program, and one by its name or subject, not
//! only its degree. Matches whose words are all whole come first, then those
//! that leave fewer of the name's words untyped, then those whose subject
//! has given the most grades, as subject search ranks subjects, then
//! majors, options, certificates and minors, then by name.

#[cfg(test)]
mod tests;

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use super::{
    super::{
        Database, Result,
        queries::programs::{self, Kind, Program},
    },
    Query, is_number, words,
};

/// The words that name each kind of program, besides its degree's.
fn kind_words(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Major => &["major"],
        Kind::Option => &["option"],
        Kind::Certificate => &["certificate", "cert"],
        Kind::Minor => &["minor"],
    }
}

/// The order of kinds among a subject's programs that match alike: majors
/// first, since most searches for a program are for one.
fn kind_order(kind: Kind) -> u8 {
    match kind {
        Kind::Major => 0,
        Kind::Option => 1,
        Kind::Certificate => 2,
        Kind::Minor => 3,
    }
}

/// How a typed word fits a known word, worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    None,
    Start,
    Whole,
}

/// How typed `word` fits `known`: whole when it's the word, but for a
/// plural `s` on either ("science" for Sciences, "stats" for STAT); its
/// start when `start` allows a word to match one.
fn fit(word: &str, known: &str, start: bool) -> Fit {
    if known == word
        || known.strip_suffix('s') == Some(word)
        || word.strip_suffix('s') == Some(known)
    {
        Fit::Whole
    } else if start && known.starts_with(word) {
        Fit::Start
    } else {
        Fit::None
    }
}

/// How typed `word` fits the best of `known`.
fn best(word: &str, known: &[String], start: bool) -> Fit {
    known
        .iter()
        .map(|known| fit(word, known, start))
        .max()
        .unwrap_or(Fit::None)
}

/// A program with the words that name it.
#[derive(Debug)]
struct Entry {
    program: Program,
    /// Its name's words, less its degree's: `computer`, `sciences`.
    name: Vec<String>,
    /// How many of `name`'s first words are its subject's name.
    subject_words: usize,
    /// Its subject's abbreviation's and aliases' words: `comp`, `sci`,
    /// `compsci`, `cs`; empty without a subject.
    aliases: Vec<String>,
    /// How many grades its subject has given, 0 without one.
    graded: i64,
    /// Its degree's and kind's words: `bs`, `major`.
    degree: Vec<String>,
}

/// How well a program matches a query, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    /// Whether a word matched only the start of a known word.
    partial: bool,
    /// How many of the name's words no typed word names.
    untyped: usize,
    /// Its subject's grades, the most first, as subject search ranks
    /// subjects: "cs" names COMP SCI's Computer Sciences before CS&D's
    /// Communication Sciences and Disorders.
    popularity: Reverse<i64>,
    /// [`kind_order`].
    kind: u8,
}

impl Entry {
    /// How well `query` matches the program, and whether its words name it
    /// outright ([`Found::lead`]), or `None` when a word doesn't name it or
    /// only its degree and kind do. A word that's any program's degree or
    /// kind, in `degrees`, names only those: "bs" is BS, not BSE's subject.
    fn matches(&self, query: &Query, degrees: &HashSet<String>) -> Option<(Rank, bool)> {
        let mut typed = vec![false; self.name.len()];
        let (mut named, mut by_subject, mut by_degree, mut whole) = (false, false, false, true);
        for (i, word) in query.words.iter().enumerate() {
            let start = starts(query, i);
            let a_degree = degrees.contains(word);
            let mut in_name = Fit::None;
            for (known, seen) in self.name.iter().zip(&mut typed) {
                let fit = if a_degree {
                    Fit::None
                } else {
                    fit(word, known, start)
                };
                *seen |= fit != Fit::None;
                in_name = in_name.max(fit);
            }
            let in_subject = if a_degree {
                Fit::None
            } else {
                best(word, &self.aliases, start)
            };
            let in_degree = best(word, &self.degree, start);
            let fit = in_name.max(in_subject).max(in_degree);
            if fit == Fit::None {
                return None;
            }
            named |= in_name.max(in_subject) != Fit::None;
            by_subject |= in_subject != Fit::None;
            by_degree |= in_degree == Fit::Whole;
            whole &= fit == Fit::Whole;
        }
        if !named {
            return None;
        }
        // A subject's alias names the words of the subject's name.
        if by_subject {
            typed
                .iter_mut()
                .take(self.subject_words)
                .for_each(|t| *t = true);
        }
        let rank = Rank {
            partial: !whole,
            untyped: typed.iter().filter(|typed| !**typed).count(),
            popularity: Reverse(self.graded),
            kind: kind_order(self.program.kind),
        };
        Some((rank, whole && by_degree))
    }
}

/// Whether `query`'s `i`th word matches the start of a known word, as
/// search's terms do when matching every word: a word of three or more
/// letters, or the last typed, since it may be half typed, unless it's a
/// lone letter.
fn starts(query: &Query, i: usize) -> bool {
    let word = &query.words[i];
    let short = word.chars().count() < 3 || is_number(word);
    let lone_letter = query.words.len() == 1 && word.chars().count() == 1 && !is_number(word);
    !short || (i == query.last && !lone_letter)
}

/// The programs a query names, best first.
#[derive(Debug)]
pub struct Found<'a> {
    /// The programs, best first.
    pub programs: Vec<&'a Program>,
    /// Whether they lead a search's results, above its courses: every word
    /// is a whole word of the first program, and one is its degree or kind,
    /// as in "bs comp sci" or "nursing bsn". A name or subject alone, such
    /// as "econ", more likely starts a course's name.
    pub lead: bool,
}

/// Every program of a release, with the words that name each.
#[derive(Debug, Default)]
pub struct Programs {
    entries: Vec<Entry>,
    /// Every program's degree and kind words.
    degrees: HashSet<String>,
}

impl Programs {
    /// Reads every program, and each subject's names, from `db`.
    ///
    /// # Errors
    ///
    /// Returns an error if SQLite fails or a program isn't valid.
    pub(in crate::data) async fn load(db: &Database) -> Result<Self> {
        let (programs, subjects) = tokio::try_join!(programs::all(db), async {
            Ok(sqlx::query_file!("src/data/search/programs/subjects.sql")
                .fetch_all(db.pool())
                .await?)
        })?;
        Ok(Self::new(
            programs,
            subjects.into_iter().map(|subject| {
                let others = format!(
                    "{} {}",
                    subject.abbreviation,
                    subject.aliases.unwrap_or_default()
                );
                (subject.name, others, subject.graded)
            }),
        ))
    }

    /// The programs, with `subjects`' names: each a subject's name, its
    /// other names, its abbreviation and aliases, and how many grades it has
    /// given.
    fn new(
        programs: Vec<Program>,
        subjects: impl IntoIterator<Item = (String, String, i64)>,
    ) -> Self {
        // A one-letter alias, such as `e` for ECON, would name a program by
        // any word typed with that letter.
        let subjects: HashMap<Vec<String>, (Vec<String>, i64)> = subjects
            .into_iter()
            .map(|(name, others, graded)| {
                let others = words(&others)
                    .into_iter()
                    .filter(|word| word.chars().count() > 1)
                    .collect();
                (words(&name), (others, graded))
            })
            .collect();
        let entries: Vec<Entry> = programs
            .into_iter()
            .map(|program| {
                let mut degree: Vec<String> = program
                    .degree
                    .as_deref()
                    .map_or_else(Vec::new, words)
                    .into_iter()
                    .chain(kind_words(program.kind).iter().map(|&w| w.to_owned()))
                    .collect();
                degree.sort_unstable();
                degree.dedup();
                // The name before its degree or an option's title, such as
                // Computer Sciences of Computer Sciences, BS.
                let subject = words(
                    program
                        .display_name
                        .split([',', ':'])
                        .next()
                        .unwrap_or_default(),
                );
                let name: Vec<String> = words(&program.display_name)
                    .into_iter()
                    .filter(|word| !degree.contains(word))
                    .collect();
                let (aliases, graded) = subjects.get(&subject).cloned().unwrap_or_default();
                Entry {
                    aliases,
                    graded,
                    subject_words: subject.len(),
                    name,
                    degree,
                    program,
                }
            })
            .collect();
        let degrees = entries
            .iter()
            .flat_map(|entry| entry.degree.iter().cloned())
            .collect();
        Self { entries, degrees }
    }

    /// Up to `limit` programs every word of `query` names, best first.
    pub fn search(&self, query: &Query, limit: usize) -> Found<'_> {
        let mut found: Vec<(Rank, bool, &Program)> = self
            .entries
            .iter()
            .filter_map(|entry| {
                entry
                    .matches(query, &self.degrees)
                    .map(|(rank, lead)| (rank, lead, &entry.program))
            })
            .collect();
        found.sort_by(|(a, _, a_program), (b, _, b_program)| {
            a.cmp(b)
                .then_with(|| a_program.display_name.cmp(&b_program.display_name))
                .then_with(|| a_program.key.cmp(&b_program.key))
        });
        let lead = found.first().is_some_and(|&(_, lead, _)| lead);
        Found {
            programs: found
                .into_iter()
                .take(limit)
                .map(|(_, _, program)| program)
                .collect(),
            lead,
        }
    }
}

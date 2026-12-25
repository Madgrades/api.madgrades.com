//! The newest Guide's programs, held in memory once per release, and which
//! ones a search's words name, for the search box's and search page's
//! majors group. There are a few hundred, so they're matched in memory, as
//! the designations are, rather than through an FTS5 table.
//!
//! A typed word names a program when it's a word of the program's name, of
//! its subject's names, or of its degree or kind. Its subject is the one
//! whose name is the start of the program's, or else the only one whose
//! name has all its words (E C E for Computer Engineering), and its names
//! are those course
//! search gives it: its abbreviation and its aliases, so "cs" and "comp sci"
//! name Computer Sciences, BS as they name COMP SCI. Its degree and kind are
//! words such as "bs", "bsn", "cert" and "minor". Words match the start of a
//! known word as search's terms do ([`term`](super::term)), and a word
//! that's another but for a plural `s` matches it whole, so "computer
//! science" names Computer Sciences and "stats" names STAT.
//!
//! Every word must name the program, and one by its name or subject, not
//! only its degree. Matches whose words are all whole come first, then those
//! that leave fewer of the name's words untyped (a subject's whole name,
//! such as "comp sci", types its words), then those whose subject has given
//! the most grades, as subject search ranks subjects, then majors, options,
//! certificates and minors, then by name.

#[cfg(test)]
mod tests;

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
};

use super::{
    super::{
        Database, Result,
        queries::programs::{self, Kind, Program},
    },
    Query, is_number, words,
};

/// The longest degree abbreviation, such as `bsn` or `jba`.
const DEGREE_LENGTH: usize = 4;

/// Every word that names a kind of program.
const KINDS: &[&str] = &["major", "option", "certificate", "cert", "minor"];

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
/// plural `s` on either of 3 or more letters ("science" for Sciences,
/// "stats" for STAT, but not "b" for BS); its start when `start` allows a
/// word to match one.
fn fit(word: &str, known: &str, start: bool) -> Fit {
    let plural = |plural: &str, singular: &str| {
        singular.chars().count() >= 3 && plural.strip_suffix('s') == Some(singular)
    };
    if known == word || plural(known, word) || plural(word, known) {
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

/// A subject's names, which name its programs as they name it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Subject {
    /// What names it outright, each a list of words: its abbreviation
    /// (`comp sci`), the same as one word (`compsci`) and each of its
    /// aliases no subject with more grades has (`cs`).
    phrases: Vec<Vec<String>>,
    /// Every word of `phrases`.
    words: Vec<String>,
    /// How many grades it has given.
    graded: i64,
}

impl Subject {
    /// Whether `typed` has every word of one of its phrases, whole.
    fn named_by(&self, typed: &[&String]) -> bool {
        self.phrases.iter().any(|phrase| {
            phrase.iter().all(|known| {
                typed
                    .iter()
                    .any(|word| fit(word, known, false) == Fit::Whole)
            })
        })
    }
}

/// A subject as course-db has it: its name, abbreviation, the aliases
/// course search gives it and how many grades it has given.
type SubjectRow = (String, String, String, i64);

/// A subject's abbreviations, aliases and grades, before the aliases
/// it shares are given to one subject.
#[derive(Default)]
struct Merged {
    abbreviations: Vec<Vec<String>>,
    aliases: Vec<String>,
    graded: i64,
}

/// Each subject's names, by its name's words. Subjects with the same name,
/// such as ENGL and ENGLISH, are one, with both abbreviations. An alias
/// that's a subject's abbreviation is that subject's; one several subjects
/// share is the one's with the most grades, as subject search ranks them,
/// so "econ" names ECON and not A A E.
fn subjects(rows: impl IntoIterator<Item = SubjectRow>) -> HashMap<Vec<String>, Subject> {
    // A word of one letter, such as `e` for ECON, would name a program by
    // any word typed with that letter.
    let long = |words: Vec<String>| -> Vec<String> {
        words
            .into_iter()
            .filter(|word| word.chars().count() > 1)
            .collect()
    };
    let mut merged: BTreeMap<Vec<String>, Merged> = BTreeMap::new();
    for (name, abbreviation, aliases, graded) in rows {
        let entry = merged.entry(words(&name)).or_default();
        let abbreviation = words(&abbreviation);
        if abbreviation.len() > 1 && abbreviation.iter().all(|w| w.chars().count() > 1) {
            entry.abbreviations.push(abbreviation.clone());
        }
        entry.abbreviations.extend(
            long(vec![abbreviation.concat()])
                .into_iter()
                .map(|w| vec![w]),
        );
        entry.aliases.extend(long(words(&aliases)));
        entry.graded += graded;
    }
    let abbreviations: HashSet<String> = merged
        .values()
        .flat_map(|subject| {
            subject
                .abbreviations
                .iter()
                .filter(|p| p.len() == 1)
                .map(|p| p[0].clone())
        })
        .collect();
    let mut owners: HashMap<&str, (i64, &Vec<String>)> = HashMap::new();
    for (name, subject) in &merged {
        for alias in &subject.aliases {
            let owner = owners.entry(alias).or_insert((subject.graded, name));
            if subject.graded > owner.0 {
                *owner = (subject.graded, name);
            }
        }
    }
    merged
        .iter()
        .map(|(name, merged)| {
            let mut phrases = merged.abbreviations.clone();
            phrases.extend(
                merged
                    .aliases
                    .iter()
                    .filter(|alias| {
                        !abbreviations.contains(*alias)
                            && owners
                                .get(alias.as_str())
                                .is_some_and(|(_, owner)| *owner == name)
                    })
                    .map(|alias| vec![alias.clone()]),
            );
            phrases.sort_unstable();
            phrases.dedup();
            let mut words: Vec<String> = phrases.iter().flatten().cloned().collect();
            words.sort_unstable();
            words.dedup();
            let subject = Subject {
                phrases,
                words,
                graded: merged.graded,
            };
            (name.clone(), subject)
        })
        .collect()
}

/// The subject named `stem`, the start of a program's name: the one of
/// that name, or else the only one whose name has every word of it, such as
/// Electrical and Computer Engineering for Computer Engineering; none
/// otherwise.
fn subject_of(subjects: &HashMap<Vec<String>, Subject>, stem: &[String]) -> Subject {
    if let Some(subject) = subjects.get(stem) {
        return subject.clone();
    }
    let mut having = subjects
        .iter()
        .filter(|(name, _)| stem.iter().all(|word| name.contains(word)));
    match (having.next(), having.next()) {
        (Some((_, subject)), None) => subject.clone(),
        _ => Subject::default(),
    }
}

/// A program with the words that name it.
#[derive(Debug)]
struct Entry {
    program: Program,
    /// Its name's words, less its degree's and qualifier's: `computer`,
    /// `sciences`.
    name: Vec<String>,
    /// How many of `name`'s first words are its subject's name.
    subject_words: usize,
    /// Its subject's names, or none without a subject.
    subject: Subject,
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
    /// only its degree and kind do. A word that's a degree or kind, in
    /// `degrees`, names only those: "bs" is BS, not BSE's alias.
    fn matches(&self, query: &Query, degrees: &HashSet<String>) -> Option<(Rank, bool)> {
        let mut typed = vec![false; self.name.len()];
        let subject_words: Vec<&String> = query
            .words
            .iter()
            .filter(|w| !degrees.contains(*w))
            .collect();
        let subject_named = self.subject.named_by(&subject_words);
        let (mut named, mut by_degree, mut whole, mut outright) = (false, false, true, true);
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
                best(word, &self.subject.words, start)
            };
            let in_degree = best(word, &self.degree, start);
            let fit = in_name.max(in_subject).max(in_degree);
            if fit == Fit::None {
                return None;
            }
            named |= in_name.max(in_subject) != Fit::None;
            by_degree |= in_degree == Fit::Whole;
            whole &= fit == Fit::Whole;
            // Outright: a whole word of the name or degree, or of a subject
            // name the words complete, so "sci" alone of COMP SCI isn't.
            outright &= in_name == Fit::Whole
                || in_degree == Fit::Whole
                || (subject_named && in_subject == Fit::Whole);
        }
        if !named {
            return None;
        }
        // A subject's name the words complete names the words of its name.
        if subject_named {
            typed
                .iter_mut()
                .take(self.subject_words)
                .for_each(|t| *t = true);
        }
        let rank = Rank {
            partial: !whole,
            untyped: typed.iter().filter(|typed| !**typed).count(),
            popularity: Reverse(self.subject.graded),
            kind: kind_order(self.program.kind),
        };
        Some((rank, outright && by_degree))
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
    /// is a whole word of the first program's name or degree, or of a whole
    /// name of its subject, and one is its degree or kind, as in "bs comp
    /// sci" or "nursing bsn". A name or subject alone, such as "econ", more
    /// likely starts a course's name.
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
                (
                    subject.name,
                    subject.abbreviation,
                    subject.aliases.unwrap_or_default(),
                    subject.graded,
                )
            }),
        ))
    }

    /// The programs, with `subjects`' names.
    fn new(programs: Vec<Program>, subjects: impl IntoIterator<Item = SubjectRow>) -> Self {
        let subjects = self::subjects(subjects);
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
                // A qualifier in parentheses, such as (L&S), tells programs
                // apart; it isn't a word students type for them, as one
                // without, such as AMEP, is.
                let qualifier = program
                    .qualifier
                    .as_deref()
                    .filter(|qualifier| qualifier.starts_with('('))
                    .map_or_else(Vec::new, words);
                let name: Vec<String> = words(&program.display_name)
                    .into_iter()
                    .filter(|word| !degree.contains(word) && !qualifier.contains(word))
                    .collect();
                Entry {
                    subject: subject_of(&subjects, &subject),
                    subject_words: subject.len(),
                    name,
                    degree,
                    program,
                }
            })
            .collect();
        // A degree's abbreviation, such as `bs`, or a kind; not a longer
        // word of a degree's name, such as Summer Certificate's `summer`.
        let degrees = entries
            .iter()
            .flat_map(|entry| entry.degree.iter())
            .filter(|word| word.chars().count() <= DEGREE_LENGTH || KINDS.contains(&word.as_str()))
            .cloned()
            .collect();
        Self { entries, degrees }
    }

    /// Up to `limit` programs of `kinds`, or of any kind when it's empty,
    /// that every word of `query` names, best first.
    pub fn search(&self, query: &Query, kinds: &[Kind], limit: usize) -> Found<'_> {
        let mut found: Vec<(Rank, bool, &Program)> = self
            .entries
            .iter()
            .filter(|entry| kinds.is_empty() || kinds.contains(&entry.program.kind))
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

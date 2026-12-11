//! A search for a subject and a course number, such as "bio 130", "cs 577"
//! or "comp sci 577", names the course listed under that subject with that
//! number, so the search page shows it as the match rather than first among
//! every course with a word starting "bio" or the number 130.
//!
//! The subject is named by its abbreviation, name or name's initials, or,
//! when none is, by the start of its abbreviation ("bio" for BIOLOGY), and
//! then by the start of its name ("computer sci"). Only subjects listing a
//! course with the number count, so "bio 130" is BIOLOGY 130 although
//! BIOCHEM's abbreviation starts with "bio" too.

use super::{Query, is_number};
use crate::data::{Database, Result};

/// The words of a subject's name its initials skip, as course-db's subject
/// initials do: "biostatistics and medical informatics" is "bmi".
const SKIPPED: &[&str] = &["and", "of", "the", "in", "for"];

/// The courses a subject and course number query names, with what found
/// them, so a filtered search can find them among its own matches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExactMatch {
    /// The course number, such as "130".
    pub number: String,
    /// The codes of the subjects the query names that list a course with
    /// the number.
    pub subject_codes: Vec<String>,
    /// The IDs of the courses listed under them with the number, most
    /// graded first.
    pub course_ids: Vec<String>,
}

/// The courses `query` names when it's a subject and a course number, or
/// `None` when it isn't one or names none.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn exact_match(db: &Database, query: &Query) -> Result<Option<ExactMatch>> {
    let Some(subject_number) = SubjectNumber::of(query) else {
        return Ok(None);
    };
    // The number column's FTS5 index finds the courses with the number at
    // once, where `courses` has no index on it.
    let number = format!("number : \"{}\"", subject_number.number);
    let listed = sqlx::query_as!(
        Listed,
        r#"SELECT l.course_id AS "course_id!: String",
               s.subject_code AS "subject_code!: String",
               coalesce(s.abbreviation, '') AS "abbreviation!: String",
               coalesce(s.name, '') AS "name!: String"
           FROM course_search f
           JOIN course_listings l ON l.course_id = f.course_id
           JOIN subjects s ON s.subject_code = l.subject_code
           LEFT JOIN course_grades g ON g.course_id = l.course_id
           WHERE course_search MATCH ?
           ORDER BY coalesce(g.graded, 0) DESC, l.course_id, l.position"#,
        number
    )
    .fetch_all(db.pool())
    .await?;
    let named = named(&subject_number.subject, &listed);
    if named.is_empty() {
        return Ok(None);
    }
    let mut subject_codes: Vec<String> = Vec::new();
    let mut course_ids: Vec<String> = Vec::new();
    for listing in named {
        if !subject_codes.contains(&listing.subject_code) {
            subject_codes.push(listing.subject_code.clone());
        }
        if !course_ids.contains(&listing.course_id) {
            course_ids.push(listing.course_id.clone());
        }
    }
    Ok(Some(ExactMatch {
        number: subject_number.number,
        subject_codes,
        course_ids,
    }))
}

/// A query that is a subject and a course number, such as "bio 130".
#[derive(Clone, Debug, PartialEq, Eq)]
struct SubjectNumber {
    /// The subject's words, lowercase and joined without spaces, such as
    /// "compsci" for "comp sci".
    subject: String,
    /// The course number, such as "130".
    number: String,
}

impl SubjectNumber {
    /// The subject and number `query` is: words of letters, at least two
    /// letters in all, then one number, typed last. A lone letter is too
    /// many subjects' initials to name one.
    fn of(query: &Query) -> Option<Self> {
        let (number, subject) = query.words.split_last()?;
        let typed_last = query.last + 1 == query.words.len();
        if !typed_last || !is_number(number) || subject.iter().any(|w| is_number(w)) {
            return None;
        }
        let subject = subject.concat();
        (subject.chars().count() >= 2).then(|| Self {
            subject,
            number: number.clone(),
        })
    }
}

/// A course with the searched number, listed under a subject.
#[derive(Debug)]
struct Listed {
    course_id: String,
    subject_code: String,
    abbreviation: String,
    name: String,
}

/// The listings of `listed` under the subjects `subject` names: those whose
/// abbreviation, name or name's initials it is, else those whose
/// abbreviation starts with it, else those whose name does.
fn named<'a>(subject: &str, listed: &'a [Listed]) -> Vec<&'a Listed> {
    let whole = |l: &Listed| {
        key(&l.abbreviation) == subject || key(&l.name) == subject || initials(&l.name) == subject
    };
    let abbreviation_start = |l: &Listed| key(&l.abbreviation).starts_with(subject);
    let name_start = |l: &Listed| key(&l.name).starts_with(subject);
    let tiers: [&dyn Fn(&Listed) -> bool; 3] = [&whole, &abbreviation_start, &name_start];
    tiers
        .into_iter()
        .map(|tier| listed.iter().filter(|l| tier(l)).collect::<Vec<_>>())
        .find(|found| !found.is_empty())
        .unwrap_or_default()
}

/// `text`'s letters and numbers, lowercase: "COMP SCI" is "compsci".
fn key(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// The first letters of `name`'s words but [`SKIPPED`] ones, lowercase:
/// "COMPUTER SCIENCES" is "cs". A name of one word has none, as its initial
/// is a lone letter.
fn initials(name: &str) -> String {
    let words: Vec<String> = super::words(name)
        .into_iter()
        .filter(|w| !SKIPPED.contains(&w.as_str()))
        .collect();
    if words.len() < 2 {
        return String::new();
    }
    words.iter().filter_map(|w| w.chars().next()).collect()
}

#[cfg(test)]
mod tests;

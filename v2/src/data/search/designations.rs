//! The Guide's course designations, such as Core GenEd: Social & Behavioral
//! Science, held in memory once per release: which courses have each, for
//! the search page's filter, and which ones a search box's words name, for
//! its suggestions.
//!
//! course-db opens read-only and immutable, so `current_course_designation`
//! can't take an index by designation; it's a few thousand courses and a few
//! dozen designations, read once when a release opens.

#[cfg(test)]
mod tests;

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use super::super::{Database, Error, Result, queries::ids_json};

/// Other names people type for a category, beyond the words the Guide
/// prints it with. A category missing here is still named by its own words.
const CATEGORY_ALIASES: &[(&str, &[&str])] = &[
    ("Core GenEd", &["gen ed", "gened", "general education"]),
    ("Breadth", &["breadth"]),
    ("Level", &["level"]),
    ("L&S Credit", &["l&s", "ls", "las", "liberal arts"]),
    (
        "Comm QR",
        &["comm", "communication", "qr", "quantitative reasoning"],
    ),
    ("Ethnic St", &["ethnic studies", "ethnic"]),
    ("Frgn Lang", &["language", "foreign language"]),
    ("Honors", &["honors"]),
    ("Grad 50%", &["grad", "graduate"]),
    ("Workplace", &["workplace"]),
];

/// The longest typed word that matches only a whole word: one or two
/// letters, as search's own short words, so "b" names Communication B and
/// not every value with a word starting with b.
const WHOLE_WORD_LENGTH: usize = 2;

/// Value words that only a whole typed word matches: filler in the Guide's
/// labels, such as Grad 50%'s "Counts toward 50% graduate coursework
/// requirement", which a course search's "course" or "count" would
/// otherwise name.
const WHOLE_ONLY_WORDS: &[&str] = &[
    "and",
    "counts",
    "courses",
    "coursework",
    "only",
    "or",
    "plus",
    "requirement",
    "toward",
];

/// `text` as a slug: Unicode NFKD without combining marks, lowercased, `&`
/// as `and`, `+` as `plus`, and every run of characters outside `a-z` and
/// `0-9` as one `-`, with none at either end.
pub fn slugify(text: &str) -> String {
    let mut slug = String::with_capacity(text.len());
    let mut gap = false;
    for c in text.nfkd().filter(|&c| !is_combining_mark(c)) {
        let word = match c {
            '&' => Some("and"),
            '+' => Some("plus"),
            _ => None,
        };
        let lower = c.to_ascii_lowercase();
        if word.is_none() && (lower.is_ascii_lowercase() || lower.is_ascii_digit()) {
            if gap && !slug.is_empty() {
                slug.push('-');
            }
            gap = false;
            slug.push(lower);
            continue;
        }
        gap = true;
        if let Some(word) = word {
            if !slug.is_empty() {
                slug.push('-');
            }
            slug.push_str(word);
        }
    }
    slug
}

/// A designation's slug: its category's and value's slugs, joined by `/`,
/// such as `core-gened/social-and-behavioral-science`.
pub fn slug(category: &str, value: &str) -> String {
    format!("{}/{}", slugify(category), slugify(value))
}

/// The words of `text`, as [`slugify`] spells them.
fn words(text: &str) -> Vec<String> {
    slugify(text)
        .split('-')
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// One designation, with the courses that have it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Designation {
    /// Its slug ([`slug`]).
    pub slug: String,
    /// Its category as the Guide prints it, such as `Core GenEd`.
    pub category: String,
    /// Its value as the Guide prints it, such as `Social & Behavioral Science`.
    pub value: String,
    /// The IDs of the courses that have it, sorted.
    course_ids: Vec<String>,
    /// The same, as the course queries bind them.
    courses: DesignatedCourses,
    /// The words that name its category: the category's own and its
    /// aliases'.
    category_words: Vec<String>,
    /// Its value's words.
    value_words: Vec<String>,
}

impl Designation {
    /// How many courses have it.
    pub fn course_count(&self) -> usize {
        self.course_ids.len()
    }

    /// Whether typed `word` names it: a word of its category's names or of
    /// its value starts with it, or is it when it's short.
    fn named_by(&self, word: &str) -> bool {
        self.category_words.iter().any(|known| matches(word, known)) || self.value_names(word)
    }

    /// Whether typed `word` names a word of its value.
    fn value_names(&self, word: &str) -> bool {
        self.value_words.iter().any(|known| matches(word, known))
    }
}

/// Whether typed `word` matches `known`: `known` starts with it, or is it
/// when it's short or `known` is filler.
fn matches(word: &str, known: &str) -> bool {
    if word.len() <= WHOLE_WORD_LENGTH || WHOLE_ONLY_WORDS.contains(&known) {
        known == word
    } else {
        known.starts_with(word)
    }
}

/// Every designation of a release, by slug.
#[derive(Debug, Default)]
pub struct Designations {
    /// The designations, the most courses first, then by slug.
    all: Vec<Designation>,
    /// Each slug's index in `all`.
    by_slug: HashMap<String, usize>,
}

impl Designations {
    /// Reads every designation from `db`.
    ///
    /// # Errors
    ///
    /// Returns an error if SQLite fails.
    pub(in crate::data) async fn load(db: &Database) -> Result<Self> {
        let rows = sqlx::query_file!("src/data/search/designations/all.sql")
            .fetch_all(db.pool())
            .await?;
        Ok(Self::new(
            rows.into_iter()
                .map(|row| (row.category, row.value, row.course_id)),
        ))
    }

    /// The designations of `rows`, each a category, value and course ID.
    /// Labels that slug alike are one designation, with the first label
    /// by category and value, since a slug names one list of courses.
    fn new(rows: impl IntoIterator<Item = (String, String, String)>) -> Self {
        let mut labels: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        for (category, value, course_id) in rows {
            labels
                .entry((category, value))
                .or_default()
                .insert(course_id);
        }
        let mut by_slug: BTreeMap<String, (String, String, BTreeSet<String>)> = BTreeMap::new();
        for ((category, value), course_ids) in labels {
            by_slug
                .entry(slug(&category, &value))
                .or_insert_with(|| (category, value, BTreeSet::new()))
                .2
                .extend(course_ids);
        }
        let mut all: Vec<Designation> = by_slug
            .into_iter()
            .map(|(slug, (category, value, course_ids))| {
                let aliases = CATEGORY_ALIASES
                    .iter()
                    .filter(|(named, _)| *named == category)
                    .flat_map(|(_, aliases)| aliases.iter().copied());
                let mut category_words: Vec<String> = words(&category)
                    .into_iter()
                    .chain(aliases.flat_map(words))
                    .collect();
                category_words.sort_unstable();
                category_words.dedup();
                Designation {
                    value_words: words(&value),
                    slug,
                    category,
                    value,
                    courses: DesignatedCourses::of(&course_ids),
                    course_ids: course_ids.into_iter().collect(),
                    category_words,
                }
            })
            .collect();
        all.sort_by(|a, b| {
            b.course_count()
                .cmp(&a.course_count())
                .then_with(|| a.slug.cmp(&b.slug))
        });
        let by_slug = all
            .iter()
            .enumerate()
            .map(|(i, designation)| (designation.slug.clone(), i))
            .collect();
        Self { all, by_slug }
    }

    /// Every designation, the most courses first, then by slug.
    pub fn all(&self) -> &[Designation] {
        &self.all
    }

    /// The designations `slugs` name, in their order, each once.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidArgument`] if a slug names no designation.
    pub fn named(&self, slugs: &[String]) -> Result<Vec<&Designation>> {
        let mut named: Vec<&Designation> = Vec::with_capacity(slugs.len());
        for slug in slugs {
            let designation = self
                .by_slug
                .get(slug)
                .and_then(|&i| self.all.get(i))
                .ok_or_else(|| {
                    Error::InvalidArgument(format!(
                        "designations has {slug:?}, which isn't a designation."
                    ))
                })?;
            if !named.iter().any(|d| d.slug == designation.slug) {
                named.push(designation);
            }
        }
        Ok(named)
    }

    /// Up to `limit` designations that every word of `query` names, by
    /// their category or a word of their value: those whose value more of
    /// the words name first, so "quantitative reasoning" puts Quantitative
    /// Reasoning B before Communication B, then the most courses first.
    pub fn suggest(&self, query: &str, limit: usize) -> Vec<&Designation> {
        let mut typed = words(query);
        typed.sort_unstable();
        typed.dedup();
        if typed.is_empty() {
            return Vec::new();
        }
        let mut named: Vec<(usize, &Designation)> = self
            .all
            .iter()
            .filter(|designation| typed.iter().all(|word| designation.named_by(word)))
            .map(|designation| {
                let in_value = typed
                    .iter()
                    .filter(|word| designation.value_names(word))
                    .count();
                (in_value, designation)
            })
            .collect();
        // A stable sort keeps `all`'s order, the most courses first, among
        // those alike.
        named.sort_by_key(|&(in_value, _)| Reverse(in_value));
        named
            .into_iter()
            .take(limit)
            .map(|(_, designation)| designation)
            .collect()
    }
}

/// The courses that a request's designations keep, as the JSON array of
/// their IDs that the course queries bind, made once per designation when a
/// release opens rather than on every query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesignatedCourses(Arc<str>);

impl DesignatedCourses {
    fn of<'a>(ids: impl IntoIterator<Item = &'a String>) -> Self {
        Self(ids_json(ids.into_iter().map(String::as_str)).into())
    }

    /// The courses' IDs, as a JSON array of strings.
    pub fn ids_json(&self) -> &str {
        &self.0
    }
}

/// The courses that `designations` keep, or `None` without any: those
/// with at least one of each category's designations. Designations of one
/// category are choices of the same kind, such as Breadth: Humanities or
/// Literature, so a course needs any of them; across categories, such as
/// that and Level: Advanced, it needs all.
pub fn courses_matching(designations: &[&Designation]) -> Option<DesignatedCourses> {
    let mut categories: BTreeMap<&str, Vec<&Designation>> = BTreeMap::new();
    // By the slug's category, as `new` merges labels that slug alike.
    for &designation in designations {
        let category = designation
            .slug
            .split_once('/')
            .map_or(designation.slug.as_str(), |(category, _)| category);
        categories.entry(category).or_default().push(designation);
    }
    let mut groups = categories.into_values();
    let first = groups.next()?;
    let rest: Vec<Vec<&Designation>> = groups.collect();
    if let [only] = first.as_slice()
        && rest.is_empty()
    {
        return Some(only.courses.clone());
    }
    let has_any = |group: &[&Designation], id: &String| {
        group
            .iter()
            .any(|designation| designation.course_ids.binary_search(id).is_ok())
    };
    let first_ids: BTreeSet<&String> = first
        .iter()
        .flat_map(|designation| &designation.course_ids)
        .collect();
    Some(DesignatedCourses::of(
        first_ids
            .into_iter()
            .filter(|id| rest.iter().all(|group| has_any(group, id))),
    ))
}

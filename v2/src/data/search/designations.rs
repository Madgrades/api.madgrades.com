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

/// The names people type for designations, whole: a category, the start of
/// its values (empty for all) and the names. The Guide files Communication
/// and Quantitative Reasoning under one category, "Comm QR", but they're
/// two requirements, so neither's names are the other's. A category missing
/// here is named by its own words.
const NAMES: &[(&str, &str, &[&str])] = &[
    (
        "Core GenEd",
        "",
        &[
            "core gened",
            "core gen ed",
            "gen ed",
            "gen eds",
            "gened",
            "geneds",
            "general education",
        ],
    ),
    ("Breadth", "", &["breadth"]),
    ("Level", "", &["level"]),
    (
        "L&S Credit",
        "",
        &[
            "l&s credit",
            "ls credit",
            "l&s",
            "ls",
            "las",
            "liberal arts",
        ],
    ),
    ("Comm QR", "Communication", &["comm", "communication"]),
    ("Comm QR", "Quantitative", &["qr", "quantitative reasoning"]),
    (
        "Ethnic St",
        "",
        &["ethnic st", "ethnic studies", "ethnic", "esr"],
    ),
    ("Frgn Lang", "", &["language", "foreign language"]),
    ("Honors", "", &["honors"]),
    ("Grad 50%", "", &["grad", "graduate"]),
    ("Workplace", "", &["workplace"]),
];

/// Typed words read as others: names run together, and ordinals the Guide
/// prints as "3rd".
const SPELLINGS: &[(&str, &[&str])] = &[
    ("comma", &["comm", "a"]),
    ("commb", &["comm", "b"]),
    ("qra", &["qr", "a"]),
    ("qrb", &["qr", "b"]),
    ("first", &["1st"]),
    ("second", &["2nd"]),
    ("third", &["3rd"]),
    ("fourth", &["4th"]),
    ("fifth", &["5th"]),
];

/// Typed words that name nothing beside others, as in "easy gen eds" or
/// "ethnic studies requirement".
const FILLER: &[&str] = &[
    "class",
    "classes",
    "course",
    "courses",
    "easy",
    "part",
    "requirement",
    "requirements",
    "with",
];

/// The most designations a query that names a category or value outright
/// gets: more than any category has, so "breadth" gets all of Breadth's.
const NAMED_LIMIT: usize = 10;

/// The most any other query gets, such as "soc", which more likely starts a
/// course's name.
const OTHER_LIMIT: usize = 3;

/// The levels in order. Values of [`BY_LABEL`]'s categories sort by label.
const LEVELS: &[&str] = &["Elementary", "Intermediate", "Advanced"];
const BY_LABEL: &[&str] = &["Comm QR", "Frgn Lang"];

/// Designations whose courses also count for a wider one, so the wider one's
/// list holds them: the wider slug, then the narrower. The 2026-27 Guide
/// says courses with the Laboratory one "also meet the definitions for the
/// Natural Science & Wellness designation" (courses PDF, page 4). It says
/// no such thing of Literature and Humanities: that some degrees count one
/// toward the other is the degrees' rule, so those lists stay apart.
const INCLUDED: &[(&str, &str)] = &[(
    "core-gened/natural-science-and-wellness",
    "core-gened/natural-science-and-wellness-plus-lab",
)];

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

/// One designation, with the courses that count for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Designation {
    /// Its slug ([`slug`]).
    pub slug: String,
    /// Its category as the Guide prints it, such as `Core GenEd`.
    pub category: String,
    /// Its value as the Guide prints it, such as `Social & Behavioral Science`.
    pub value: String,
    /// The IDs of the courses that count for it, sorted: those with the
    /// label, with an "or" label that names it, or with one it includes.
    course_ids: Vec<String>,
    /// The same, as the course queries bind them.
    courses: DesignatedCourses,
    /// The names of its category or requirement, each a list of words.
    names: Vec<Vec<String>>,
    /// Its value's words.
    value_words: Vec<String>,
}

impl Designation {
    /// How many courses count for it.
    pub fn course_count(&self) -> usize {
        self.course_ids.len()
    }

    /// The designation of a label and the courses that count for it.
    fn new(slug: String, category: String, value: String, course_ids: BTreeSet<String>) -> Self {
        Self {
            names: names(&category, &value),
            value_words: words(&value),
            courses: DesignatedCourses::of(&course_ids),
            course_ids: course_ids.into_iter().collect(),
            slug,
            category,
            value,
        }
    }

    /// Whether every word of `typed` names it: a word of one of its names or
    /// of its value starts with it, or is it when it's short. A name's later
    /// words count only beside its first, so "education" alone isn't
    /// General Education.
    fn named_by(&self, typed: &[String]) -> bool {
        let is_typed = |known: &String| typed.iter().any(|word| matches(word, known));
        let begun: Vec<&String> = self
            .names
            .iter()
            .filter(|name| name.first().is_some_and(is_typed))
            .flatten()
            .collect();
        typed
            .iter()
            .all(|word| begun.iter().any(|known| matches(word, known)) || self.value_names(word))
    }

    /// Whether typed `word` names a word of its value.
    fn value_names(&self, word: &str) -> bool {
        self.value_words.iter().any(|known| matches(word, known))
    }

    /// Whether `typed` names it outright: every word is a whole word of its
    /// names or value, and together they have all of one name ("gen ed",
    /// "comm b") or of its value ("humanities"). A level alone, such as
    /// "elementary", more likely starts a course's name.
    fn named_outright(&self, typed: &[String]) -> bool {
        let by_name = self.names.iter().any(|name| all_typed(name, typed));
        let by_value = self.category != "Level" && all_typed(&self.value_words, typed);
        (by_name || by_value)
            && typed.iter().all(|word| {
                let mut known = self.names.iter().flatten().chain(&self.value_words);
                known.any(|known| is_word(word, known))
            })
    }
}

/// Whether `typed` has every word of `known`, whole, but for filler.
fn all_typed(known: &[String], typed: &[String]) -> bool {
    known
        .iter()
        .filter(|known| !WHOLE_ONLY_WORDS.contains(&known.as_str()))
        .all(|known| typed.iter().any(|word| is_word(word, known)))
}

/// The names of `category`'s `value`, each a list of words.
fn names(category: &str, value: &str) -> Vec<Vec<String>> {
    let mut known = NAMES
        .iter()
        .filter(|(named, ..)| *named == category)
        .peekable();
    if known.peek().is_none() {
        return vec![words(category)];
    }
    known
        .filter(|(_, start, _)| value.starts_with(start))
        .flat_map(|(_, _, names)| names.iter().map(|name| words(name)))
        .collect()
}

/// The words of a typed query: [`SPELLINGS`] read as they mean, each once,
/// without [`FILLER`] unless nothing else was typed.
fn typed_words(query: &str) -> Vec<String> {
    let mut typed: Vec<String> = words(query)
        .into_iter()
        .flat_map(
            |word| match SPELLINGS.iter().find(|(spelled, _)| *spelled == word) {
                Some((_, meant)) => meant.iter().map(|&word| word.to_owned()).collect(),
                None => vec![word],
            },
        )
        .collect();
    typed.sort_unstable();
    typed.dedup();
    if typed.iter().any(|word| !FILLER.contains(&word.as_str())) {
        typed.retain(|word| !FILLER.contains(&word.as_str()));
    }
    typed
}

/// Whether typed `word` is `known`, or its plural when `known` has 3 or
/// more letters ("sciences" for Science).
fn is_word(word: &str, known: &str) -> bool {
    word == known || (known.len() > WHOLE_WORD_LENGTH && word.strip_suffix('s') == Some(known))
}

/// Whether typed `word` matches `known`: it's that word, or the start of it
/// unless it's short or `known` is filler.
fn matches(word: &str, known: &str) -> bool {
    is_word(word, known)
        || (word.len() > WHOLE_WORD_LENGTH
            && !WHOLE_ONLY_WORDS.contains(&known)
            && known.starts_with(word))
}

/// The designations a query names.
#[derive(Debug, Default)]
pub struct Suggested<'a> {
    /// Best match first.
    pub designations: Vec<&'a Designation>,
    /// Whether the query names one outright, so they come before courses.
    pub lead: bool,
}

/// An "or" label, which stands for its parts.
#[derive(Debug)]
struct Either {
    label: Designation,
    /// Its parts' slugs, as the label orders them.
    parts: Vec<String>,
}

/// Every designation of a release, by slug.
#[derive(Debug, Default)]
pub struct Designations {
    /// The designations, the most courses first, then by slug.
    all: Vec<Designation>,
    /// Each slug's index in `all`.
    by_slug: HashMap<String, usize>,
    /// The "or" labels, such as Breadth: Humanities or Social Science. The
    /// Guide counts their courses for one part or the other (undergraduate
    /// PDF, page 440), so they're in each part's list, and the label is no
    /// designation of its own.
    either: Vec<Either>,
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
        let parts_of: Vec<(String, Vec<String>)> = by_slug
            .iter()
            .filter_map(|(label, (category, value, _))| {
                let parts: Vec<String> = value
                    .split(" or ")
                    .map(|part| slug(category, part))
                    .collect();
                (parts.len() > 1 && parts.iter().all(|part| by_slug.contains_key(part)))
                    .then(|| (label.clone(), parts))
            })
            .collect();
        let mut either = Vec::with_capacity(parts_of.len());
        for (label, parts) in parts_of {
            let Some((category, value, course_ids)) = by_slug.remove(&label) else {
                continue;
            };
            for part in &parts {
                if let Some((_, _, ids)) = by_slug.get_mut(part) {
                    ids.extend(course_ids.iter().cloned());
                }
            }
            either.push(Either {
                label: Designation::new(label, category, value, course_ids),
                parts,
            });
        }
        for (wider, narrower) in INCLUDED {
            let included = by_slug.get(*narrower).map(|(_, _, ids)| ids.clone());
            if let (Some(included), Some((_, _, ids))) = (included, by_slug.get_mut(*wider)) {
                ids.extend(included);
            }
        }
        let mut all: Vec<Designation> = by_slug
            .into_iter()
            .map(|(slug, (category, value, course_ids))| {
                Designation::new(slug, category, value, course_ids)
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
        Self {
            all,
            by_slug,
            either,
        }
    }

    /// Every designation, the most courses first, then by slug.
    pub fn all(&self) -> &[Designation] {
        &self.all
    }

    /// The designation `slug` names, unless it's an "or" label's or unknown.
    fn get(&self, slug: &str) -> Option<&Designation> {
        self.by_slug.get(slug).and_then(|&i| self.all.get(i))
    }

    /// The designations `slugs` name, in their order, each once; an "or"
    /// label's slug names its parts. A slug that names none is left out
    /// beside ones that do, as instructors that don't exist are, so one old
    /// slug doesn't lose a link's others.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidArgument`] if there are slugs and none names a
    /// designation.
    pub fn named(&self, slugs: &[String]) -> Result<Vec<&Designation>> {
        let mut named: Vec<&Designation> = Vec::with_capacity(slugs.len());
        for slug in slugs {
            let either = self.either.iter().find(|either| either.label.slug == *slug);
            let slugs = either.map_or(std::slice::from_ref(slug), |either| &either.parts);
            for designation in slugs.iter().filter_map(|slug| self.get(slug)) {
                if !named.iter().any(|d| d.slug == designation.slug) {
                    named.push(designation);
                }
            }
        }
        match slugs.first() {
            Some(slug) if named.is_empty() => Err(Error::InvalidArgument(format!(
                "designations has {slug:?}, which isn't a designation."
            ))),
            _ => Ok(named),
        }
    }

    /// The designations that every word of `query` names, by one of their
    /// names or a word of their value: those whose value more of the words
    /// name first, then the most courses first; or, when they're all of one
    /// category with an order of its own, such as Level, in that order. All
    /// of them, up to [`NAMED_LIMIT`], when it names one outright, and
    /// otherwise the first [`OTHER_LIMIT`]. An "or" label's whole value, as a
    /// course page prints it, names its parts.
    pub fn suggest(&self, query: &str) -> Suggested<'_> {
        let typed = typed_words(query);
        if typed.is_empty() {
            return Suggested::default();
        }
        if let Some(either) = self.either.iter().find(|Either { label, .. }| {
            label.named_by(&typed) && all_typed(&label.value_words, &typed)
        }) {
            return Suggested {
                designations: either
                    .parts
                    .iter()
                    .filter_map(|part| self.get(part))
                    .collect(),
                lead: true,
            };
        }
        let mut found: Vec<&Designation> = self
            .all
            .iter()
            .filter(|designation| designation.named_by(&typed))
            .collect();
        // Stable sorts keep `all`'s order, the most courses first, among
        // those alike.
        found.sort_by_key(|designation| {
            Reverse(
                typed
                    .iter()
                    .filter(|word| designation.value_names(word))
                    .count(),
            )
        });
        if let Some(category) = found.first().map(|first| first.category.as_str())
            && found.iter().all(|d| d.category == category)
        {
            if category == "Level" {
                found.sort_by_key(|d| LEVELS.iter().position(|level| *level == d.value));
            } else if BY_LABEL.contains(&category) {
                found.sort_by(|a, b| a.value.cmp(&b.value));
            }
        }
        let lead = found.iter().any(|d| d.named_outright(&typed));
        found.truncate(if lead { NAMED_LIMIT } else { OTHER_LIMIT });
        Suggested {
            designations: found,
            lead,
        }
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

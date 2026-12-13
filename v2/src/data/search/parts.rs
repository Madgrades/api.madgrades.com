//! A course search's parts: its tiers' matches, each course in one, and the
//! description tier among them.

use super::{Query, description, is_number, tiers::Match};
use crate::data::queries::list::Plan;

/// A part of a course search's results, each course in one.
pub(super) enum Part {
    /// The courses whose number, subjects and titles match `query`, an FTS5
    /// query for a tier's words ([`Match::parts`]), which matches
    /// `every_word` or some, as typed or with `typos`, and that the
    /// description tier hasn't, if it's `after_description`.
    Words {
        query: String,
        every_word: bool,
        typos: bool,
        after_description: bool,
    },
    /// The courses whose description matches every word and whose number,
    /// subjects and titles don't ([`super::description`]).
    Description,
}

impl Part {
    /// Whether the part's courses match every word in their number,
    /// subjects and titles, as typed or with typos.
    pub(super) fn every_word(&self) -> bool {
        matches!(
            self,
            Self::Words {
                every_word: true,
                ..
            }
        )
    }
}

/// `plan` for `part`'s matches, where `every` is the FTS5 query for every
/// word that the description tier matches.
pub(super) fn matching(plan: Plan, part: Part, every: Option<&str>) -> Plan {
    let every = every.unwrap_or_default().to_owned();
    match part {
        Part::Words {
            query,
            after_description,
            ..
        } => {
            let plan = plan.and("course_search MATCH ?", query);
            if after_description {
                plan.and(description::NOT_DESCRIBED, every)
            } else {
                plan
            }
        }
        Part::Description => plan
            .and(description::DESCRIBED, every.clone())
            .and(description::NOT_MATCHED, every),
    }
}

/// A course search's parts, in the order their matches rank: `matches`'
/// tiers, with the description tier after those that match every word if
/// the release is `described` and `query` has no number, and then the FTS5
/// query for every word that tier matches, with typos if the query has any.
/// After every title tier that matches every word, even with typos, since
/// students misspell titles far more often than they search a word only a
/// description has. A number in a description names another course, as a
/// requisite, so a query with a number, such as "comp sci 300", is about
/// the course it names, not the ones that mention it.
pub(super) fn parts(
    query: &Query,
    matches: &Match,
    described: bool,
) -> (Vec<Part>, Option<String>) {
    let every_count = matches.every_count();
    let has_number = query.words.iter().any(|word| is_number(word));
    let every = (described && !has_number)
        .then(|| matches.tiers(false).last().map(|every| (*every).to_owned()))
        .flatten();
    let mut parts: Vec<Part> = matches
        .parts()
        .into_iter()
        .enumerate()
        .map(|(i, (query, typos))| Part::Words {
            query,
            every_word: i < every_count,
            typos,
            after_description: every.is_some() && i >= every_count,
        })
        .collect();
    if every.is_some() {
        parts.insert(every_count, Part::Description);
    }
    (parts, every)
}

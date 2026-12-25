//! What a program's page shows: the program with its requirements, every
//! course they name with its grades, and the requisite links between those
//! courses. Each table is read once for all of them, so the page runs the
//! same statements however many courses it shows.

use std::collections::{HashMap, HashSet};

use super::{
    catalog::{self, ListedCourse},
    course_page::{self, GpaCounts},
    course_summaries,
    courses::{self, Course},
    programs::{self, Group, Program},
};
use crate::data::{
    Database, Result,
    requisite_graph::{LinkKind, RequisiteGraph},
};

/// A requisite link between two of the page's courses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// The course whose requisites name `earlier`.
    pub course_id: String,
    /// The course they name.
    pub earlier_id: String,
    /// How they name it.
    pub kind: LinkKind,
}

/// Everything the page shows, before it's shaped for the wire.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgramPageRows {
    /// The program.
    pub program: Program,
    /// Its requirement groups, in order.
    pub groups: Vec<Group>,
    /// Each listing the groups name, once, in the order they first name it,
    /// with the course it names, if any.
    pub listings: Vec<(String, Option<ListedCourse>)>,
    /// The listings' courses, by ID.
    pub courses: HashMap<String, Course>,
    /// Their A to F grades over every term, by ID, for those with any.
    pub grades: HashMap<String, GpaCounts>,
    /// The newest term each was offered in, by ID, for those not offered in
    /// the last [`RECENT_YEARS`](course_summaries::RECENT_YEARS) years.
    pub old_terms: HashMap<String, i64>,
    /// The requisite links between the listings' courses, by course then
    /// earlier course.
    pub links: Vec<Link>,
    /// The program's options, in the order the Guide prints them.
    pub options: Vec<Program>,
}

/// The page of the program with `key`.
///
/// # Errors
///
/// Returns [`crate::data::Error::NotFound`] if there's no such program, and
/// an error if SQLite fails or course-db's rows aren't valid.
pub async fn read(db: &Database, key: &str, graph: &RequisiteGraph) -> Result<ProgramPageRows> {
    let ((program, groups), options) =
        tokio::try_join!(programs::get(db, key), programs::options(db, key))?;
    let mut seen = HashSet::new();
    let names: Vec<&str> = groups
        .iter()
        .flat_map(|g| &g.items)
        .flat_map(|i| &i.alternatives)
        .flat_map(|a| &a.listings)
        .map(String::as_str)
        .filter(|listing| seen.insert(*listing))
        .collect();
    let found = catalog::courses(db, names.iter().copied()).await?;
    let listings: Vec<(String, Option<ListedCourse>)> = names
        .iter()
        .map(|&listing| (listing.to_owned(), found.get(listing).cloned()))
        .collect();

    let mut seen = HashSet::new();
    let ids: Vec<&str> = listings
        .iter()
        .filter_map(|(_, course)| course.as_ref().map(|course| course.id.as_str()))
        .filter(|id| seen.insert(*id))
        .collect();
    let (courses, grades, summaries) = tokio::try_join!(
        courses::batch_get(db, &ids),
        course_page::totals(db, ids.iter().copied()),
        course_summaries::batch_get(db, ids.iter().copied()),
    )?;
    let mut links: Vec<Link> = ids
        .iter()
        .flat_map(|&earlier| {
            graph
                .later(earlier)
                .into_iter()
                .filter(|later| seen.contains(later.course_id.as_str()))
                .map(move |later| Link {
                    course_id: later.course_id,
                    earlier_id: earlier.to_owned(),
                    kind: later.kind,
                })
        })
        .collect();
    links.sort_by(|a, b| (&a.course_id, &a.earlier_id).cmp(&(&b.course_id, &b.earlier_id)));
    Ok(ProgramPageRows {
        program,
        groups,
        listings,
        courses: courses.into_iter().map(|c| (c.id.clone(), c)).collect(),
        grades,
        old_terms: summaries
            .into_iter()
            .filter(|(_, summary)| summary.recent_term_codes.is_empty())
            .map(|(id, summary)| (id, summary.last_term_code))
            .collect(),
        links,
        options,
    })
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    use crate::data::testing::database;

    const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
    const CS_300: &str = "07eabcce-fdab-3781-99ca-7dc2dc3544ae";
    const CS_400: &str = "e449f054-a344-3556-b18a-5333e51ceb82";

    async fn page(db: &Database, key: &str) -> ProgramPageRows {
        let graph = db.requisite_graph().await.unwrap();
        read(db, key, graph).await.unwrap()
    }

    #[gtest]
    #[tokio::test]
    async fn reads_a_program_s_courses_and_the_links_between_them() {
        let db = database().await;
        let rows = page(&db, "computer-sciences-bs").await;
        expect_that!(rows.program.display_name, eq("Computer Sciences, BS"));
        expect_that!(
            rows.listings.first(),
            some(eq(&(
                "MATH 221".to_owned(),
                Some(ListedCourse {
                    id: "2c825f2f-8ffd-32eb-b4a5-5ae0b15642db".to_owned(),
                    code: "eyxc".to_owned(),
                })
            )))
        );
        expect_that!(
            rows.listings,
            contains(eq(&(
                "COMP SCI 300".to_owned(),
                Some(ListedCourse {
                    id: CS_300.to_owned(),
                    code: "mgeo".to_owned(),
                })
            )))
        );
        expect_that!(rows.courses.contains_key(CS_300), eq(true));
        expect_that!(rows.grades.get(CS_252).map(GpaCounts::graded), some(gt(0)));
        expect_that!(
            rows.links,
            contains(eq(&Link {
                course_id: CS_300.to_owned(),
                earlier_id: CS_252.to_owned(),
                kind: LinkKind::OneOf,
            }))
        );
        expect_that!(
            rows.links,
            contains(eq(&Link {
                course_id: CS_400.to_owned(),
                earlier_id: CS_300.to_owned(),
                kind: LinkKind::OneOf,
            }))
        );
    }

    #[gtest]
    #[tokio::test]
    async fn names_each_listing_once() {
        let db = database().await;
        let rows = page(&db, "computer-sciences-bs").await;
        let mut seen = HashSet::new();
        expect_that!(rows.listings.iter().all(|(l, _)| seen.insert(l)), eq(true));
    }

    #[gtest]
    #[tokio::test]
    async fn runs_the_same_statements_however_many_courses_it_shows() {
        let db = database().await;
        let graph = db.requisite_graph().await.unwrap();
        let count = async |key: &str| {
            let before = db.statements();
            read(&db, key, graph).await.unwrap();
            db.statements() - before
        };
        expect_that!(
            count("computer-sciences-bs").await,
            eq(count("computer-sciences-certificate").await)
        );
    }
}

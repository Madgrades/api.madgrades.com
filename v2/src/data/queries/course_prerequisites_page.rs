//! What a course's prerequisites page shows: its requisites, the courses
//! whose requisites name it, and every course either names, with their
//! grades. Each table is read once for all of them, so the page runs the
//! same statements however many courses it shows.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{
    catalog,
    course_page::{self, GpaCounts},
    courses::{self, Course},
    ids_json,
    requisites::{self, Coverage, Requisites, invalid_row, tree_listings},
};
use crate::data::{
    Database, Result,
    requisite_graph::{LaterCourse, RequisiteGraph},
};

/// A course whose requisites name the page's course.
#[derive(Clone, Debug, PartialEq)]
pub struct Later {
    /// The course and how its requisites name the page's.
    pub link: LaterCourse,
    /// How much of its requisites course-db read.
    pub coverage: Coverage,
    /// The tree course-db read from them, if any.
    pub tree: Option<Value>,
    /// Its requisites as the catalog prints them.
    pub text: String,
    /// The listings whose credit keeps a student out of it.
    pub exclusions: Vec<String>,
}

/// Everything the page shows, before it's shaped for the wire.
#[derive(Clone, Debug, PartialEq)]
pub struct PrerequisitesPageRows {
    /// The page's course.
    pub course: Course,
    /// Its requisites.
    pub requisites: Requisites,
    /// The courses whose requisites name it.
    pub later: Vec<Later>,
    /// Each listing its requisites or a later course's tree or exclusions
    /// name, once, in order, with the ID of the course it names, if any.
    pub listings: Vec<(String, Option<String>)>,
    /// The page's course, the later courses and the listings' courses, by
    /// ID.
    pub courses: HashMap<String, Course>,
    /// Their A to F grades over every term, by ID, for those with any.
    pub grades: HashMap<String, GpaCounts>,
    /// The subject codes of their listings in their latest term, by ID, the
    /// main one first.
    pub latest_subjects: HashMap<String, Vec<String>>,
    /// The text of the requisites of the courses its own requisites name, by
    /// ID, for those the catalog prints.
    pub next_texts: HashMap<String, String>,
}

/// The page of `course`, a course with a page in `graph`.
///
/// # Errors
///
/// Returns an error if SQLite fails or course-db's rows aren't valid.
pub async fn read(
    db: &Database,
    course: Course,
    graph: &RequisiteGraph,
) -> Result<PrerequisitesPageRows> {
    let links = graph.later(&course.id);
    let later_ids = ids_json(links.iter().map(|l| l.course_id.as_str()));
    let (requisites, later_rows) = tokio::try_join!(requisites::get(db, &course.id), async {
        Ok(sqlx::query_file!(
            "src/data/queries/course_prerequisites_page/later.sql",
            later_ids
        )
        .fetch_all(db.pool())
        .await?)
    },)?;
    let mut later: Vec<Later> = Vec::with_capacity(later_rows.len());
    let mut links: HashMap<String, LaterCourse> = links
        .into_iter()
        .map(|link| (link.course_id.clone(), link))
        .collect();
    for row in later_rows {
        let coverage = Coverage::parse(Some(&row.status))
            .ok_or_else(|| invalid_row(&row.course_id, &format!("status {:?}", row.status)))?;
        let tree = row
            .tree
            .map(|tree| serde_json::from_str::<Value>(&tree))
            .transpose()
            .map_err(|e| invalid_row(&row.course_id, &e.to_string()))?;
        let exclusions = requisites::exclusions(&row.course_id, row.exclusions.as_deref())?;
        // A link is from a course with requisites, so each row has one.
        if let Some(link) = links.remove(&row.course_id) {
            later.push(Later {
                link,
                coverage,
                tree,
                text: row.text,
                exclusions,
            });
        }
    }
    later.sort_by(|a, b| a.link.course_id.cmp(&b.link.course_id));

    let mut names: Vec<String> = match &requisites {
        Requisites::InCatalog(own) => own.courses.iter().map(|(l, _)| l.clone()).collect(),
        Requisites::NotInCatalog => Vec::new(),
    };
    for later in &later {
        if let Some(tree) = &later.tree {
            tree_listings(tree, &mut names);
        }
        for listing in &later.exclusions {
            if !names.contains(listing) {
                names.push(listing.clone());
            }
        }
    }
    let found = catalog::courses(db, names.iter().map(String::as_str)).await?;
    let listings: Vec<(String, Option<String>)> = names
        .into_iter()
        .map(|listing| {
            let id = found.get(&listing).map(|course| course.id.clone());
            (listing, id)
        })
        .collect();

    let mut ids: Vec<&str> = later.iter().map(|l| l.link.course_id.as_str()).collect();
    ids.extend(listings.iter().filter_map(|(_, id)| id.as_deref()));
    let mut seen = HashSet::from([course.id.as_str()]);
    ids.retain(|id| seen.insert(id));
    let mut with_own = vec![course.id.as_str()];
    with_own.extend(&ids);
    let next_ids = match &requisites {
        Requisites::InCatalog(own) => own.courses.as_slice(),
        Requisites::NotInCatalog => &[],
    }
    .iter()
    .filter_map(|(_, course)| course.as_ref().map(|course| course.id.as_str()));
    let (others, grades, latest_subjects, next_texts) = tokio::try_join!(
        courses::batch_get(db, &ids),
        course_page::totals(db, with_own.iter().copied()),
        course_page::latest_subjects(db, with_own.iter().copied()),
        requisites::texts(db, next_ids),
    )?;
    let mut courses: HashMap<String, Course> =
        others.into_iter().map(|c| (c.id.clone(), c)).collect();
    courses.insert(course.id.clone(), course.clone());
    Ok(PrerequisitesPageRows {
        course,
        requisites,
        later,
        listings,
        courses,
        grades,
        latest_subjects,
        next_texts,
    })
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    use crate::data::{requisite_graph::LinkKind, testing::database};

    const CS_300: &str = "07eabcce-fdab-3781-99ca-7dc2dc3544ae";
    const CS_400: &str = "e449f054-a344-3556-b18a-5333e51ceb82";
    const CS_540: &str = "9c6bf9c7-02b9-3540-af32-ca0fce138f07";
    const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";

    async fn page(db: &Database, id: &str) -> PrerequisitesPageRows {
        let graph = db.requisite_graph().await.unwrap();
        let course = courses::get(db, id).await.unwrap();
        read(db, course, graph).await.unwrap()
    }

    #[gtest]
    #[tokio::test]
    async fn reads_a_course_s_requisites_and_the_courses_they_lead_to() {
        let db = database().await;
        let rows = page(&db, CS_300).await;
        expect_that!(
            rows.later,
            elements_are![
                field!(
                    Later.link,
                    eq(&LaterCourse {
                        course_id: CS_540.to_owned(),
                        kind: LinkKind::OneOf,
                        old_term: None,
                    })
                ),
                field!(
                    Later.link,
                    eq(&LaterCourse {
                        course_id: CS_400.to_owned(),
                        kind: LinkKind::OneOf,
                        old_term: None,
                    })
                ),
            ]
        );
        expect_that!(rows.later[0].coverage, eq(Coverage::Full));
        // Its own requisites' listings come first, then the later courses'.
        expect_that!(
            rows.listings.first(),
            some(eq(&("COMP SCI 200".to_owned(), rows.listings[0].1.clone())))
        );
        expect_that!(
            rows.listings,
            contains(eq(&(
                "COMP SCI/E C E 252".to_owned(),
                Some(CS_252.to_owned())
            )))
        );
        expect_that!(
            rows.listings,
            contains(eq(&(
                "MATH 340".to_owned(),
                Some("d7d1cfd4-742a-30c0-997e-00a3ce4c6086".to_owned())
            )))
        );
        expect_that!(rows.courses.contains_key(CS_540), eq(true));
        expect_that!(rows.courses.contains_key(CS_252), eq(true));
        expect_that!(rows.grades.get(CS_252).map(GpaCounts::graded), some(gt(0)));
    }

    #[gtest]
    #[tokio::test]
    async fn runs_the_same_statements_however_many_courses_it_shows() {
        let db = database().await;
        let graph = db.requisite_graph().await.unwrap();
        let count = async |id: &str| {
            let course = courses::get(&db, id).await.unwrap();
            let before = db.statements();
            read(&db, course, graph).await.unwrap();
            db.statements() - before
        };
        // COMP SCI 300 leads to two courses and names many; COMP SCI 540
        // leads to none.
        expect_that!(count(CS_300).await, eq(count(CS_540).await));
    }
}

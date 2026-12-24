//! `programs/{program}`: the undergraduate programs the newest Guide prints,
//! from course-db's `current_program` tables, by the key course-db gives
//! each, such as `computer-sciences-bs`.

use std::collections::BTreeMap;

use sqlx::{FromRow, QueryBuilder, Sqlite};

use super::{
    catalog::{CatalogSource, SourceRow},
    list::{FilterField, ListRequest, Op, Page, Plan, Value},
};
use crate::data::{Database, Error, Result};

/// What kind of program it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A major.
    Major,
    /// An option within a major.
    Option,
    /// A certificate.
    Certificate,
    /// A minor.
    Minor,
}

/// How the program's CIP code was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CipMatch {
    /// The major's own row in the UW System's major codes.
    Linked,
    /// An option's, from its major.
    Inherited,
    /// No row matched.
    Unlinked,
    /// Not looked up, as for certificates and minors.
    NotApplicable,
}

/// A program, without its requirements.
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    /// Its key, such as `computer-sciences-bs`.
    pub key: String,
    /// Its name as the Guide prints it.
    pub display_name: String,
    /// What kind of program it is.
    pub kind: Kind,
    /// Its degree, such as `BS`.
    pub degree: Option<String>,
    /// What tells it from a program of the same name, such as `(CALS)`.
    pub qualifier: Option<String>,
    /// An option's major's key, if found.
    pub parent: Option<String>,
    /// An option's own name.
    pub option_title: Option<String>,
    /// Whether its page was found in the text.
    pub found: bool,
    /// Its CIP code, such as `11.0701`.
    pub cip_code: Option<String>,
    /// How the CIP code was found.
    pub cip_match: CipMatch,
    /// Why there is no CIP code, when there isn't.
    pub cip_reason: Option<String>,
    /// Where the Guide printed its page.
    pub source: CatalogSource,
}

/// How much of a requirement group the Guide asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// Every course of the group.
    All,
    /// This many of its items.
    Courses(i64),
    /// At least this many credits from it.
    Credits(i64),
}

impl Rule {
    /// The rule in course-db's `rule` and `rule_count` columns, or `None`
    /// when the Guide states none; `Err` when the two disagree.
    fn parse(rule: Option<&str>, count: Option<i64>) -> std::result::Result<Option<Self>, String> {
        match (rule, count) {
            (None, None) => Ok(None),
            (Some("all"), None) => Ok(Some(Self::All)),
            (Some("courses"), Some(n)) if n > 0 => Ok(Some(Self::Courses(n))),
            (Some("credits"), Some(n)) if n > 0 => Ok(Some(Self::Credits(n))),
            (rule, count) => Err(format!("rule {rule:?} with count {count:?}")),
        }
    }
}

/// A group of a program's requirements.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// Its position in the program, from 1.
    pub number: i64,
    /// The section heading it is under.
    pub section: String,
    /// Its own label, if any.
    pub label: Option<String>,
    /// How much of it the Guide asks for, if it says.
    pub rule: Option<Rule>,
    /// The fewest credits printed, if any.
    pub credits_min: Option<i64>,
    /// The most credits printed, if any.
    pub credits_max: Option<i64>,
    /// Its items, in order.
    pub items: Vec<Item>,
    /// Its course ranges, in order.
    pub ranges: Vec<Range>,
    /// Where the Guide printed the heading.
    pub source: CatalogSource,
}

/// A line of a requirement group, which any of its alternatives satisfies.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Its position in its group, from 1.
    pub number: i64,
    /// Its alternatives, in order.
    pub alternatives: Vec<Alternative>,
}

/// One way to satisfy an item: all of its listings.
#[derive(Clone, Debug, PartialEq)]
pub struct Alternative {
    /// Listings such as `MATH 221`.
    pub listings: Vec<String>,
    /// The title the Guide prints.
    pub title: Option<String>,
    /// The fewest credits printed, if any.
    pub credits_min: Option<i64>,
    /// The most credits printed, if any.
    pub credits_max: Option<i64>,
    /// Where the Guide printed it.
    pub source: CatalogSource,
}

/// A range of a subject's course numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Range {
    /// The subject's abbreviation.
    pub subject: String,
    /// The lowest course number.
    pub first_number: i64,
    /// The highest course number, if the range has a top.
    pub last_number: Option<i64>,
}

/// A row of [`SELECT`], and of `programs/get.sql`.
#[derive(FromRow)]
struct Row {
    key: String,
    display_name: String,
    kind: String,
    degree: Option<String>,
    qualifier: Option<String>,
    parent_key: Option<String>,
    option_title: Option<String>,
    found: i64,
    cip_code: Option<String>,
    cip_status: Option<String>,
    cip_reason: Option<String>,
    page: Option<i64>,
    edition_id: String,
    edition_key: String,
    edition_url: String,
    path: String,
    archive_commit: String,
    asset_url: Option<String>,
}

impl TryFrom<Row> for Program {
    type Error = Error;

    fn try_from(row: Row) -> Result<Self> {
        let kind = match row.kind.as_str() {
            "major" => Kind::Major,
            "option" => Kind::Option,
            "certificate" => Kind::Certificate,
            "minor" => Kind::Minor,
            other => return Err(invalid_row(&row.key, &format!("kind {other:?}"))),
        };
        let cip_match = match row.cip_status.as_deref() {
            Some("linked") => CipMatch::Linked,
            Some("inherited") => CipMatch::Inherited,
            Some("unlinked") => CipMatch::Unlinked,
            None => CipMatch::NotApplicable,
            Some(other) => return Err(invalid_row(&row.key, &format!("CIP status {other:?}"))),
        };
        Ok(Self {
            display_name: row.display_name,
            kind,
            degree: row.degree,
            qualifier: row.qualifier,
            parent: row.parent_key,
            option_title: row.option_title,
            found: row.found != 0,
            cip_code: row.cip_code,
            cip_match,
            cip_reason: row.cip_reason,
            source: CatalogSource::from(SourceRow {
                edition_id: row.edition_id,
                edition_key: row.edition_key,
                edition_url: row.edition_url,
                path: row.path,
                archive_commit: row.archive_commit,
                asset_url: row.asset_url,
                page: row.page,
                column: None,
            }),
            key: row.key,
        })
    }
}

const SELECT: &str = "SELECT program.program_key AS key, program.name AS display_name, \
    program.kind AS kind, program.degree AS degree, program.qualifier AS qualifier, \
    program.parent_key AS parent_key, program.option_name AS option_title, \
    program.found AS found, program.cip_code AS cip_code, program.cip_status AS cip_status, \
    program.cip_reason AS cip_reason, program.source_page AS page, \
    edition.edition_id AS edition_id, edition.key AS edition_key, edition.url AS edition_url, \
    pdf.path AS path, pdf.archive_commit AS archive_commit, pdf.asset_url AS asset_url \
    FROM current_program AS program \
    INNER JOIN source_file AS pdf USING (source_file_id) \
    INNER JOIN source_edition AS edition ON pdf.seq = edition.seq";

/// [`SELECT`]'s rows, to count.
const COUNT: &str = "SELECT 1 FROM current_program AS program";

const ORDER: &[(&str, &str)] = &[("name", "program.program_key")];

const FILTERS: &[FilterField] = &[FilterField {
    name: "kind",
    op: Op::Equals,
    condition: "program.kind = ?",
    parse: kind,
}];

/// A `kind` filter's value, such as `KIND_MAJOR`, as course-db's `kind`.
fn kind(value: &str) -> Option<Value> {
    let kind = match value {
        "KIND_MAJOR" => "major",
        "KIND_OPTION" => "option",
        "KIND_CERTIFICATE" => "certificate",
        "KIND_MINOR" => "minor",
        _ => return None,
    };
    Some(Value::Text(kind.to_owned()))
}

/// Lists the programs, by key, filtered by `kind`.
///
/// # Errors
///
/// Returns [`Error::InvalidArgument`] if `request` isn't valid.
pub async fn list(db: &Database, request: &ListRequest) -> Result<Page<Program>> {
    let page = Plan::new(request, ORDER, FILTERS, "name", "program.program_key")?
        .counting_from(COUNT)
        .page::<Row>(db, SELECT)
        .await?;
    let items = page
        .items
        .into_iter()
        .map(Program::try_from)
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next_page_token: page.next_page_token,
        total_size: page.total_size,
    })
}

/// Every program, by key, without its requirements.
///
/// # Errors
///
/// Returns an error if SQLite fails or a row isn't a valid program.
pub async fn all(db: &Database) -> Result<Vec<Program>> {
    sqlx::query_file_as!(Row, "src/data/queries/programs/all.sql")
        .fetch_all(db.pool())
        .await?
        .into_iter()
        .map(Program::try_from)
        .collect()
}

/// The options whose major is the program with `key`, in the order the Guide
/// prints them, without their requirements.
///
/// # Errors
///
/// Returns an error if SQLite fails or a row isn't valid.
pub async fn options(db: &Database, key: &str) -> Result<Vec<Program>> {
    let mut query = QueryBuilder::<Sqlite>::new(SELECT);
    query
        .push(" WHERE program.parent_key = ")
        .push_bind(key)
        .push(" ORDER BY program.source_page ASC, program.program_key ASC");
    query
        .build_query_as::<Row>()
        .fetch_all(db.pool())
        .await?
        .into_iter()
        .map(Program::try_from)
        .collect()
}

/// Gets the program with `key` and its requirement groups, in order.
///
/// # Errors
///
/// Returns [`Error::NotFound`] if there's no such program.
pub async fn get(db: &Database, key: &str) -> Result<(Program, Vec<Group>)> {
    let row = sqlx::query_file_as!(Row, "src/data/queries/programs/get.sql", key)
        .fetch_optional(db.pool())
        .await?
        .ok_or_else(|| Error::NotFound(format!("programs/{key} doesn't exist.")))?;
    let program = Program::try_from(row)?;

    let mut groups: BTreeMap<i64, Group> = BTreeMap::new();
    for row in sqlx::query_file!("src/data/queries/programs/groups.sql", key)
        .fetch_all(db.pool())
        .await?
    {
        groups.insert(
            row.number,
            Group {
                number: row.number,
                section: row.section,
                rule: Rule::parse(row.rule.as_deref(), row.rule_count)
                    .map_err(|e| invalid_row(key, &format!("group {}: {e}", row.number)))?,
                label: row.label,
                credits_min: row.credits_min,
                credits_max: row.credits_max,
                items: Vec::new(),
                ranges: Vec::new(),
                source: CatalogSource::from(SourceRow {
                    edition_id: row.edition_id,
                    edition_key: row.edition_key,
                    edition_url: row.edition_url,
                    path: row.path,
                    archive_commit: row.archive_commit,
                    asset_url: row.asset_url,
                    page: row.page,
                    column: row.column,
                }),
            },
        );
    }
    for row in sqlx::query_file!("src/data/queries/programs/items.sql", key)
        .fetch_all(db.pool())
        .await?
    {
        let listings: Vec<String> = serde_json::from_str(&row.courses)
            .map_err(|e| invalid_row(key, &format!("item's courses: {e}")))?;
        let alternative = Alternative {
            listings,
            title: row.title,
            credits_min: row.credits_min,
            credits_max: row.credits_max,
            source: CatalogSource::from(SourceRow {
                edition_id: row.edition_id,
                edition_key: row.edition_key,
                edition_url: row.edition_url,
                path: row.path,
                archive_commit: row.archive_commit,
                asset_url: row.asset_url,
                page: row.page,
                column: row.column,
            }),
        };
        let group = groups
            .get_mut(&row.group_number)
            .ok_or_else(|| invalid_row(key, "item without its group"))?;
        match group.items.last_mut() {
            Some(item) if item.number == row.item_number => item.alternatives.push(alternative),
            _ => group.items.push(Item {
                number: row.item_number,
                alternatives: vec![alternative],
            }),
        }
    }
    for row in sqlx::query_file!("src/data/queries/programs/ranges.sql", key)
        .fetch_all(db.pool())
        .await?
    {
        groups
            .get_mut(&row.group_number)
            .ok_or_else(|| invalid_row(key, "range without its group"))?
            .ranges
            .push(Range {
                subject: row.subject,
                first_number: row.first_number,
                last_number: row.last_number,
            });
    }
    Ok((program, groups.into_values().collect()))
}

fn invalid_row(key: &str, what: &str) -> Error {
    Error::Sqlite(sqlx::Error::Decode(
        format!("course-db's program {key} has an invalid {what}").into(),
    ))
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    use crate::data::testing::database;

    #[gtest]
    #[tokio::test]
    async fn gets_a_program_with_its_requirements_in_order() {
        let db = database().await;
        let (program, groups) = get(&db, "computer-sciences-bs").await.unwrap();
        expect_that!(program.display_name, eq("Computer Sciences, BS"));
        expect_that!(program.kind, eq(Kind::Major));
        expect_that!(program.cip_code.as_deref(), some(eq("11.0101")));
        expect_that!(program.cip_match, eq(CipMatch::Linked));
        expect_that!(program.source.page, some(eq(757)));
        expect_that!(groups.first().map(|g| g.number), some(eq(1)));
        let numbers: Vec<i64> = groups.iter().map(|g| g.number).collect();
        expect_that!(numbers.is_sorted(), eq(true));
        let first = &groups[0].items[0].alternatives[0];
        expect_that!(first.listings, elements_are![eq("MATH 221")]);
        expect_that!(first.source.page, some(eq(759)));
    }

    #[gtest]
    fn reads_a_group_s_rule_only_when_its_columns_agree() {
        expect_that!(Rule::parse(None, None), ok(none()));
        expect_that!(Rule::parse(Some("all"), None), ok(some(eq(&Rule::All))));
        expect_that!(
            Rule::parse(Some("courses"), Some(2)),
            ok(some(eq(&Rule::Courses(2))))
        );
        expect_that!(
            Rule::parse(Some("credits"), Some(9)),
            ok(some(eq(&Rule::Credits(9))))
        );
        expect_that!(Rule::parse(Some("courses"), None), err(anything()));
        expect_that!(Rule::parse(Some("all"), Some(1)), err(anything()));
        expect_that!(Rule::parse(None, Some(1)), err(anything()));
        expect_that!(Rule::parse(Some("some"), Some(1)), err(anything()));
    }

    #[gtest]
    #[tokio::test]
    async fn gets_an_option_with_its_major() {
        let db = database().await;
        let (program, _) = get(&db, "biology-evolutionary-biology-bs-cals")
            .await
            .unwrap();
        expect_that!(program.kind, eq(Kind::Option));
        expect_that!(program.parent.as_deref(), some(eq("biology-bs-cals")));
        expect_that!(program.cip_match, eq(CipMatch::Inherited));
    }

    #[gtest]
    #[tokio::test]
    async fn a_missing_program_is_not_found() {
        let db = database().await;
        expect_that!(
            get(&db, "nope").await,
            err(matches_pattern!(Error::NotFound(anything())))
        );
    }

    #[gtest]
    #[tokio::test]
    async fn lists_programs_by_key_filtered_by_kind() {
        let db = database().await;
        let all = list(&db, &ListRequest::default()).await.unwrap();
        let keys: Vec<String> = all.items.iter().map(|p| p.key.clone()).collect();
        expect_that!(
            keys,
            elements_are![
                eq("biology-bs-cals"),
                eq("biology-evolutionary-biology-bs-cals"),
                eq("computer-sciences-bs"),
                eq("computer-sciences-certificate"),
            ]
        );
        expect_that!(all.total_size, some(eq(4)));
        let certificate = all.items.last().unwrap();
        expect_that!(certificate.cip_match, eq(CipMatch::NotApplicable));

        let majors = list(
            &db,
            &ListRequest::parse("", 0, "", 0, "", "kind = KIND_MAJOR").unwrap(),
        )
        .await
        .unwrap();
        expect_that!(majors.total_size, some(eq(2)));
        let nope = ListRequest::parse("", 0, "", 0, "", "kind = KIND_NOPE").unwrap();
        expect_that!(
            list(&db, &nope).await,
            err(matches_pattern!(Error::InvalidArgument(anything())))
        );
    }
}

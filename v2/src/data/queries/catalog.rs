//! What the Guide's catalogs print, shared by the resources that come from
//! them: where an edition printed something, and the courses its listings
//! name.

use std::collections::HashMap;

use crate::data::{Database, Result};

/// Where Madgrades keeps its copies of files small enough for git, such as
/// DAPIR's workbooks, by commit and path. The Guide's PDFs are too big for git
/// and are kept as release assets instead (`source_file.asset_url`).
const ARCHIVE: &str = "https://github.com/Madgrades/madgrades-pdf-archive/blob";

/// Where an edition of a source printed something: the Guide's catalogs, or
/// another yearly publication such as DAPIR's list of the largest courses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogSource {
    /// The edition's ID, such as `guide-catalog:ay:2026-27:2`.
    pub edition: String,
    /// The academic year it's for, such as `2026-27`.
    pub academic_year: String,
    /// The file to link: where its publisher keeps it, such as DAPIR's
    /// workbook, or Madgrades' archived copy for a file the archive keeps as a
    /// release asset. The Guide's PDFs are those, since the Guide replaces its
    /// `courses.pdf` and `undergrad.pdf` with each edition and no longer
    /// serves them at all.
    pub url: String,
    /// Madgrades' archived copy of the file: its release asset, such as a
    /// Guide PDF's, or else the file in git at the archive's commit.
    pub archive_url: String,
    /// The page, from 1, if known.
    pub page: Option<i64>,
    /// The page's column, from 1, if known.
    pub column: Option<i64>,
}

/// A source's columns as course-db's `source_edition` and `source_file`
/// have them.
pub(super) struct SourceRow {
    pub edition_id: String,
    pub edition_key: String,
    pub edition_url: String,
    pub path: String,
    pub archive_commit: String,
    /// The file's release asset, if it's kept as one rather than in git.
    pub asset_url: Option<String>,
    pub page: Option<i64>,
    pub column: Option<i64>,
}

impl From<SourceRow> for CatalogSource {
    fn from(row: SourceRow) -> Self {
        let archive_url = row
            .asset_url
            .unwrap_or_else(|| format!("{ARCHIVE}/{}/{}", row.archive_commit, row.path));
        // An edition's URL is either a single file's own URL, or the folder
        // its PDFs were published in, such as the Guide's, where a file's name
        // alone is no longer a working link: cite the archived copy instead.
        let url = if row.edition_url.ends_with('/') {
            archive_url.clone()
        } else {
            row.edition_url
        };
        Self {
            academic_year: row
                .edition_key
                .strip_prefix("ay:")
                .unwrap_or(&row.edition_key)
                .to_owned(),
            edition: row.edition_id,
            url,
            archive_url,
            page: row.page,
            column: row.column,
        }
    }
}

/// The courses `listings` name, by listing: for a listing such as `MATH 222`
/// or `COMP SCI/E C E 252`, the course most recently taught under the first
/// of its subjects that has one with its number. A listing that names no
/// course isn't in the map.
///
/// # Errors
///
/// Returns an error if SQLite fails.
pub async fn courses(
    db: &Database,
    listings: impl IntoIterator<Item = &str>,
) -> Result<HashMap<String, String>> {
    let mut candidates = Vec::new();
    let mut owners = Vec::new();
    for listing in listings {
        let Some((subjects, number)) = listing.rsplit_once(' ') else {
            continue;
        };
        for subject in subjects.split('/') {
            candidates.push(serde_json::json!([candidates.len(), subject, number]));
            owners.push(listing);
        }
    }
    let json = serde_json::Value::Array(candidates).to_string();
    let rows = sqlx::query_file!("src/data/queries/catalog/listings.sql", json)
        .fetch_all(db.pool())
        .await?;
    let mut found = HashMap::new();
    // Candidates come in order, so the first of a listing's subjects with a
    // course wins.
    for row in rows {
        let (Ok(position), Some(course)) = (usize::try_from(row.position), row.course_id) else {
            continue;
        };
        if let Some(listing) = owners.get(position) {
            found.entry((*listing).to_owned()).or_insert(course);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;

    use super::*;
    use crate::data::testing::database;

    #[gtest]
    #[tokio::test]
    async fn finds_the_course_of_each_listing_under_any_of_its_subjects() {
        let db = database().await;
        let found = courses(
            &db,
            ["COMP SCI 300", "E C E/COMP SCI 252", "MATH 999", "nonsense"],
        )
        .await
        .unwrap();
        expect_that!(
            found,
            unordered_elements_are![
                (
                    eq("COMP SCI 300"),
                    eq("07eabcce-fdab-3781-99ca-7dc2dc3544ae")
                ),
                (
                    eq("E C E/COMP SCI 252"),
                    eq("cac576c6-784e-3f56-8a53-6000c77c9a70")
                ),
            ]
        );
    }

    const COURSES_ASSET: &str = "https://github.com/Madgrades/madgrades-pdf-archive/releases/download/archive-assets/1e291db01da04bd7acd3366d1d71d2b03ea67ad45e1cf4d101f85513638e2b5c.pdf";

    #[gtest]
    fn links_a_guide_pdf_to_its_release_asset() {
        // The Guide's PDFs are too big for git: the archive keeps each as a
        // release asset, so a blob URL at the commit would be a 404. The
        // Guide's own `courses.pdf` is gone too.
        let source = CatalogSource::from(SourceRow {
            edition_id: "guide-catalog:ay:2026-27:2".to_owned(),
            edition_key: "ay:2026-27".to_owned(),
            edition_url: "https://guide.wisc.edu/pdf/".to_owned(),
            path: "catalog/2026-27-spring/courses.pdf".to_owned(),
            archive_commit: "3390783".to_owned(),
            asset_url: Some(COURSES_ASSET.to_owned()),
            page: Some(820),
            column: Some(1),
        });
        expect_that!(source.academic_year, eq("2026-27"));
        expect_that!(source.url, eq(COURSES_ASSET));
        expect_that!(source.archive_url, eq(COURSES_ASSET));
        expect_that!(source.page, some(eq(820)));
    }

    /// Every `guide.wisc.edu/pdf/<file>` URL under `dir`, as `path: url`.
    fn guide_pdf_urls(dir: &std::path::Path, found: &mut Vec<String>) {
        const PREFIX: &str = "guide.wisc.edu/pdf/";
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                guide_pdf_urls(&path, found);
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for (at, _) in text.match_indices(PREFIX) {
                let file: String = text[at + PREFIX.len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || "-_.#=".contains(*c))
                    .collect();
                if !file.is_empty() {
                    found.push(format!("{}: {PREFIX}{file}", path.display()));
                }
            }
        }
    }

    #[gtest]
    fn links_no_guide_pdf_by_its_own_url() {
        // The Guide's `courses.pdf` and `undergrad.pdf` are gone, and the
        // archive's manifest records only the folder they were published in,
        // `https://guide.wisc.edu/pdf/`. A PDF is cited by its archived copy.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut found = Vec::new();
        for dir in ["src", "proto", "docs", "templates", "static", "config"] {
            let dir = root.join(dir);
            if dir.is_dir() {
                guide_pdf_urls(&dir, &mut found);
            }
        }
        expect_that!(found, is_empty());
    }

    #[gtest]
    fn links_a_file_kept_in_git_to_its_blob() {
        let source = CatalogSource::from(SourceRow {
            edition_id: "dapir-top-100:ay:2025-26:1".to_owned(),
            edition_key: "ay:2025-26".to_owned(),
            edition_url: "https://uwmadison.box.com/s/example".to_owned(),
            path: "dapir/top-100/2025-26/2025-26_100_Largest_Courses.xlsx".to_owned(),
            archive_commit: "3390783".to_owned(),
            asset_url: None,
            page: None,
            column: None,
        });
        expect_that!(
            source.archive_url,
            eq(
                "https://github.com/Madgrades/madgrades-pdf-archive/blob/3390783/dapir/top-100/2025-26/2025-26_100_Largest_Courses.xlsx"
            )
        );
    }
}

use googletest::prelude::*;

use super::*;
use crate::{config::SiteLinks, proto::madgrades::v2::GpaGradeCounts};

#[gtest]
fn computes_grades() {
    let grades = Grades::new(&GpaGradeCounts {
        a: 2,
        ab: 1,
        b: 1,
        bc: 0,
        c: 0,
        d: 0,
        f: 0,
    })
    .unwrap();
    expect_that!(grades.graded, eq(4));
    expect_that!(grades.gpa, some(eq(3.63)));
    expect_that!(grades.percent.a, eq(50.0));
    expect_that!(
        grades.describe(),
        eq("GPA 3.63 from 4 A to F grades (50% A)")
    );
    expect_that!(Grades::new(&GpaGradeCounts::default()), none());
}

#[gtest]
fn links_to_the_site() {
    let course = |name: &str, legacy: &[&str]| Course {
        name: format!("courses/{name}"),
        legacy_ids: legacy.iter().map(|&id| id.to_owned()).collect(),
        ..Course::default()
    };
    let (a, b) = (course("a", &["old-a"]), course("b", &[]));
    let site = Site {
        url: "https://madgrades.com",
        links: SiteLinks::V2,
    };
    expect_that!(
        site.course(&a, Some("instructors/0000000001"), Some("terms/1252")),
        eq("https://madgrades.com/courses/a?instructorId=0000000001&termCode=1252")
    );
    expect_that!(
        site.comparison(&a, &b),
        eq("https://madgrades.com/courses/a?compareWith=b")
    );
    expect_that!(
        site.instructor("instructors/0000000001"),
        eq("https://madgrades.com/instructors/0000000001")
    );
    expect_that!(
        site.subject("subjects/266"),
        eq("https://madgrades.com/subjects/266")
    );

    // v1 knows courses by their legacy IDs, and has no instructor or
    // subject pages.
    let v1 = Site {
        links: SiteLinks::V1,
        ..site
    };
    expect_that!(
        v1.course(&a, Some("instructors/0000000001"), Some("terms/1252")),
        eq("https://madgrades.com/courses/old-a?instructorId=1&termCode=1252")
    );
    expect_that!(
        v1.comparison(&b, &a),
        eq("https://madgrades.com/courses/b?compareWith=old-a")
    );
    expect_that!(
        v1.instructor("instructors/0000000001"),
        eq("https://madgrades.com/search?instructors%5B%5D=1")
    );
    expect_that!(
        v1.subject("subjects/266"),
        eq("https://madgrades.com/search?subjects%5B%5D=266")
    );
}

#[gtest]
fn names_courses_by_their_codes() {
    let subjects = HashMap::from([(
        "subjects/266".to_owned(),
        Subject {
            name: "subjects/266".to_owned(),
            abbreviation: "COMP SCI".to_owned(),
            ..Subject::default()
        },
    )]);
    let course = Course {
        number: "252".to_owned(),
        subjects: vec!["subjects/266".to_owned(), "subjects/320".to_owned()],
        ..Course::default()
    };
    expect_that!(
        codes(&course, &subjects),
        elements_are![eq("COMP SCI 252"), eq("subjects/320 252")]
    );
}

#[gtest]
fn links_each_page_to_its_sources() {
    let site = Site {
        url: "https://madgrades.com",
        links: SiteLinks::V2,
    };
    let link = PageLink::new(site, "https://madgrades.com/courses/a".to_owned());
    expect_that!(
        link.sources_url.as_deref(),
        some(eq("https://madgrades.com/courses/a#sources"))
    );
    let json = serde_json::to_value(&link).unwrap();
    expect_that!(
        json["sources_url"].as_str(),
        some(eq("https://madgrades.com/courses/a#sources"))
    );

    // v1 pages have no Sources section, so the answer gives none.
    let v1 = Site {
        links: SiteLinks::V1,
        ..site
    };
    let json = serde_json::to_value(PageLink::new(
        v1,
        "https://madgrades.com/courses/a".to_owned(),
    ))
    .unwrap();
    expect_that!(json.get("sources_url"), none());
}

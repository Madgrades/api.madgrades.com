use googletest::prelude::*;

use super::*;
use crate::data::{
    queries::{catalog::CatalogSource, programs::CipMatch},
    testing::database,
};

/// Programs as course-db's release of the 2026-27 Guide has them: key,
/// name, kind and degree.
const RELEASE: &[(&str, &str, Kind, &str)] = &[
    (
        "agricultural-and-applied-economics-bs",
        "Agricultural and Applied Economics, BS",
        Kind::Major,
        "BS",
    ),
    ("biology-bs-cals", "Biology, BS (CALS)", Kind::Major, "BS"),
    (
        "computer-engineering-bs",
        "Computer Engineering, BS",
        Kind::Major,
        "BS",
    ),
    (
        "computer-engineering-machine-learning-and-data-science-bs-bs",
        "Computer Engineering: Machine Learning and Data Science, BS",
        Kind::Option,
        "BS",
    ),
    (
        "computer-sciences-ba",
        "Computer Sciences, BA",
        Kind::Major,
        "BA",
    ),
    (
        "computer-sciences-bs",
        "Computer Sciences, BS",
        Kind::Major,
        "BS",
    ),
    (
        "communication-sciences-and-disorders-ba",
        "Communication Sciences and Disorders, BA",
        Kind::Major,
        "BA",
    ),
    (
        "computer-sciences-certificate",
        "Computer Sciences, Certificate",
        Kind::Certificate,
        "Certificate",
    ),
    (
        "economic-analytics-certificate",
        "Economic Analytics, Certificate",
        Kind::Certificate,
        "Certificate",
    ),
    ("economics-ba", "Economics, BA", Kind::Major, "BA"),
    ("economics-bs", "Economics, BS", Kind::Major, "BS"),
    (
        "economics-mathematical-emphasis-ba",
        "Economics: Mathematical Emphasis",
        Kind::Option,
        "BA",
    ),
    ("economics-minor", "Economics, Minor", Kind::Minor, "Minor"),
    ("nursing-bsn", "Nursing, BSN", Kind::Major, "BSN"),
    (
        "nursing-bsn-accelerated-program",
        "Nursing, BSN (Accelerated Program)",
        Kind::Major,
        "BSN",
    ),
    ("psychology-bs", "Psychology, BS", Kind::Major, "BS"),
];

/// Subjects as the release's `subject_search` has them: name, then
/// abbreviation and aliases, with the grades `subject_grades` counts.
const SUBJECTS: &[(&str, &str, i64)] = &[
    (
        "agricultural and applied economics",
        "A A E AAE appl econ economy aae",
        57_000,
    ),
    ("communication sciences and disorders", "CS&D CSD", 33_000),
    ("biological systems engineering", "BSE  bs", 40_000),
    ("computer sciences", "COMP SCI COMPSCI  cs", 1_100_000),
    ("economics", "ECON  econ economy e", 590_000),
    ("nursing", "NURSING  n", 150_000),
    ("psychology", "PSYCH  p", 640_000),
    (
        "electrical and computer engineering",
        "E C E ECE engr ece",
        320_000,
    ),
];

fn release() -> Programs {
    let programs = RELEASE
        .iter()
        .map(|&(key, name, kind, degree)| Program {
            key: key.to_owned(),
            display_name: name.to_owned(),
            kind,
            degree: Some(degree.to_owned()),
            qualifier: None,
            parent: None,
            option_title: None,
            found: true,
            cip_code: None,
            cip_match: CipMatch::NotApplicable,
            cip_reason: None,
            source: CatalogSource {
                edition: String::new(),
                academic_year: "2026-27".to_owned(),
                url: String::new(),
                archive_url: String::new(),
                page: None,
                column: None,
            },
        })
        .collect();
    Programs::new(
        programs,
        SUBJECTS
            .iter()
            .map(|&(name, others, graded)| (name.to_owned(), others.to_owned(), graded)),
    )
}

/// The keys `query` finds, up to 3, and whether they lead.
fn found(query: &str) -> (Vec<String>, bool) {
    let programs = release();
    let found = programs.search(&Query::parse(query).unwrap(), 3);
    (
        found.programs.iter().map(|p| p.key.clone()).collect(),
        found.lead,
    )
}

#[gtest]
fn finds_computer_sciences_by_its_name_or_its_subject_s_names() {
    for query in ["computer science", "computer sciences", "comp sci", "cs"] {
        expect_that!(
            found(query),
            (
                elements_are![
                    eq("computer-sciences-ba"),
                    eq("computer-sciences-bs"),
                    eq("computer-sciences-certificate")
                ],
                eq(&false)
            ),
            "{query}"
        );
    }
}

#[gtest]
fn finds_economics_by_its_subject_s_abbreviation_majors_first() {
    expect_that!(
        found("econ"),
        (
            elements_are![
                eq("economics-ba"),
                eq("economics-bs"),
                eq("economics-minor")
            ],
            eq(&false)
        )
    );
}

#[gtest]
fn finds_nursing_bsn_before_its_longer_named_programs() {
    expect_that!(
        found("nursing"),
        (
            elements_are![eq("nursing-bsn"), eq("nursing-bsn-accelerated-program")],
            eq(&false)
        )
    );
}

#[gtest]
fn leads_when_the_words_name_a_program_and_its_degree_outright() {
    for (query, key) in [
        ("bs comp sci", "computer-sciences-bs"),
        ("comp sci bs", "computer-sciences-bs"),
        ("cs ba", "computer-sciences-ba"),
        ("computer science bs", "computer-sciences-bs"),
        ("nursing bsn", "nursing-bsn"),
        ("econ ba", "economics-ba"),
        ("economics major", "economics-ba"),
        ("comp sci cert", "computer-sciences-certificate"),
        ("economics minor", "economics-minor"),
        ("psych bs", "psychology-bs"),
    ] {
        let (keys, lead) = found(query);
        expect_that!(keys.first().map(String::as_str), some(eq(key)), "{query}");
        expect_that!(lead, eq(true), "{query}");
    }
}

#[gtest]
fn does_not_lead_on_a_half_typed_word() {
    let (keys, lead) = found("bs comp s");
    expect_that!(
        keys.first().map(String::as_str),
        some(eq("computer-sciences-bs"))
    );
    expect_that!(lead, eq(false));
}

#[gtest]
fn ranks_programs_named_alike_by_their_subject_s_grades() {
    // CS&D's abbreviation and A A E's aliases name them as well.
    expect_that!(
        found("cs").0.first().map(String::as_str),
        some(eq("computer-sciences-ba"))
    );
    expect_that!(
        found("econ bs").0.first().map(String::as_str),
        some(eq("economics-bs"))
    );
}

#[gtest]
fn ranks_whole_words_above_the_start_of_one() {
    let (keys, _) = found("economics");
    expect_that!(keys.first().map(String::as_str), some(eq("economics-ba")));
    let programs = release();
    let all = programs.search(&Query::parse("econ").unwrap(), 10);
    let last = all.programs.last().map(|p| p.key.as_str());
    expect_that!(
        last,
        some(any![
            eq("agricultural-and-applied-economics-bs"),
            eq("economic-analytics-certificate")
        ])
    );
}

#[gtest]
fn ranks_a_subject_s_programs_together_majors_first() {
    let programs = release();
    let found = programs.search(&Query::parse("computer").unwrap(), 5);
    expect_that!(
        found
            .programs
            .iter()
            .map(|p| p.key.clone())
            .collect::<Vec<_>>(),
        elements_are![
            eq("computer-sciences-ba"),
            eq("computer-sciences-bs"),
            eq("computer-sciences-certificate"),
            eq("computer-engineering-bs"),
            eq("computer-engineering-machine-learning-and-data-science-bs-bs")
        ]
    );
}

#[gtest]
fn finds_nothing_by_a_degree_a_course_or_a_letter_alone() {
    // BSE's alias `bs` is a degree too, so it names no Biological Systems
    // Engineering program.
    for query in [
        "bs",
        "bs ba",
        "minor",
        "cert",
        "cs 300",
        "comp sci 252",
        "e",
        "x",
    ] {
        expect_that!(found(query), (is_empty(), eq(&false)), "{query}");
    }
}

#[gtest]
#[tokio::test]
async fn reads_the_programs_and_their_subjects_names() {
    let db = database().await;
    let programs = db.programs().await.unwrap();
    let found = programs.search(&Query::parse("bs cs").unwrap(), 3);
    expect_that!(
        found
            .programs
            .iter()
            .map(|p| p.key.clone())
            .collect::<Vec<_>>(),
        elements_are![eq("computer-sciences-bs")]
    );
    expect_that!(found.lead, eq(true));
}

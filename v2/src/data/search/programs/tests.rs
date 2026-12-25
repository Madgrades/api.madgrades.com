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
    (
        "applied-mathematics-engineering-and-physics-bs-amep",
        "Applied Mathematics, Engineering, and Physics, BS AMEP",
        Kind::Major,
        "BS",
    ),
    ("art-bs", "Art, BS", Kind::Major, "BS"),
    ("biology-bs-cals", "Biology, BS (CALS)", Kind::Major, "BS"),
    ("biology-minor", "Biology, Minor", Kind::Minor, "Minor"),
    (
        "business-fundamentals-summer-certificate",
        "Business Fundamentals, Summer Certificate",
        Kind::Certificate,
        "Summer Certificate",
    ),
    (
        "communication-arts-bs",
        "Communication Arts, BS",
        Kind::Major,
        "BS",
    ),
    ("english-ba", "English, BA", Kind::Major, "BA"),
    (
        "mechanical-engineering-bs",
        "Mechanical Engineering, BS",
        Kind::Major,
        "BS",
    ),
    (
        "political-science-bs",
        "Political Science, BS",
        Kind::Major,
        "BS",
    ),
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

/// Subjects as the release has them: name, abbreviation, aliases and
/// grades.
const SUBJECTS: &[(&str, &str, &str, i64)] = &[
    (
        "agricultural and applied economics",
        "A A E",
        "appl econ economy aae",
        28_910,
    ),
    ("art", "ART", "", 60_000),
    ("biological systems engineering", "BSE", "bs", 40_000),
    ("communication arts", "COM ARTS", "ca", 200_000),
    ("communication sciences and disorders", "CS&D", "", 33_000),
    ("computer sciences", "COMP SCI", " cs", 244_889),
    ("consumer science", "CNSR SCI", "sci cs", 77_438),
    ("economics", "ECON", "econ economy e", 261_986),
    ("english", "ENGLISH", "eng", 161_658),
    ("english", "ENGL", "", 94_107),
    ("nursing", "NURSING", " n", 150_000),
    (
        "political science",
        "POLI SCI",
        "pol poli politics sci ps",
        186_120,
    ),
    ("psychology", "PSYCH", " p", 640_000),
    (
        "electrical and computer engineering",
        "E C E",
        "engr ece",
        146_823,
    ),
    ("mechanical engineering", "M E", "engr me", 143_508),
];

fn release() -> Programs {
    let programs = RELEASE
        .iter()
        .map(|&(key, name, kind, degree)| Program {
            key: key.to_owned(),
            display_name: name.to_owned(),
            kind,
            degree: Some(degree.to_owned()),
            // The Guide's qualifier, such as (CALS), ends the name, after the
            // degree.
            qualifier: name
                .rsplit_once(&format!(", {degree} "))
                .map(|(_, qualifier)| qualifier.to_owned()),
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
            .map(|&(name, abbreviation, aliases, graded)| {
                (
                    name.to_owned(),
                    abbreviation.to_owned(),
                    aliases.to_owned(),
                    graded,
                )
            }),
    )
}

/// The keys `query` finds, up to 3, and whether they lead.
fn found(query: &str) -> (Vec<String>, bool) {
    let programs = release();
    let found = programs.search(&Query::parse(query).unwrap(), &[], 3);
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
fn ranks_a_name_typed_whole_above_a_subject_s_name_typed_in_part() {
    // "art" is a word of COM ARTS, a subject with more grades, but names
    // only Art.
    expect_that!(
        found("art").0.first().map(String::as_str),
        some(eq("art-bs"))
    );
    expect_that!(
        found("art bs"),
        (
            elements_are![eq("art-bs"), eq("communication-arts-bs")],
            eq(&true)
        )
    );
}

#[gtest]
fn does_not_lead_on_part_of_a_subject_s_name() {
    for query in ["comp bs", "econ b", "comp sci b"] {
        expect_that!(found(query).1, eq(false), "{query}");
    }
    // `sci` alone is POLI SCI's alias, the subject with the most grades
    // that has it, so it names Political Science whole, not COMP SCI.
    expect_that!(
        found("sci bs").0.first().map(String::as_str),
        some(eq("political-science-bs"))
    );
    expect_that!(found("sci bs").1, eq(true));
}

#[gtest]
fn leaves_out_a_qualifier_and_a_shared_alias_s_other_subjects() {
    expect_that!(
        found("biology").0,
        elements_are![eq("biology-bs-cals"), eq("biology-minor")]
    );
    // `engr` is E C E's, which has more grades than M E.
    expect_that!(
        found("engr bs").0.first().map(String::as_str),
        some(eq("computer-engineering-bs"))
    );
    // `econ` is ECON's abbreviation, though A A E lists it as an alias.
    expect_that!(
        found("econ bs").0.first().map(String::as_str),
        some(eq("economics-bs"))
    );
}

#[gtest]
fn finds_a_program_by_a_long_degree_word_and_merges_subjects_named_alike() {
    expect_that!(
        found("business fundamentals summer certificate").0,
        elements_are![eq("business-fundamentals-summer-certificate")]
    );
    for query in ["engl ba", "english ba", "eng ba"] {
        expect_that!(
            found(query),
            (elements_are![eq("english-ba")], eq(&true)),
            "{query}"
        );
    }
}

#[gtest]
fn finds_a_program_by_the_only_subject_whose_name_has_its_words() {
    expect_that!(
        found("ece bs").0.first().map(String::as_str),
        some(eq("computer-engineering-bs"))
    );
    expect_that!(found("ece bs").1, eq(true));
}

#[gtest]
fn ranks_whole_words_above_the_start_of_one() {
    let (keys, _) = found("economics");
    expect_that!(keys.first().map(String::as_str), some(eq("economics-ba")));
    let programs = release();
    let all = programs.search(&Query::parse("econ").unwrap(), &[], 10);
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
    let found = programs.search(&Query::parse("computer").unwrap(), &[], 5);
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
fn finds_a_major_by_the_short_name_its_name_ends_with() {
    expect_that!(
        found("amep").0,
        elements_are![eq("applied-mathematics-engineering-and-physics-bs-amep")]
    );
}

#[gtest]
fn chooses_the_kinds_before_the_limit() {
    let programs = release();
    let keys = |kinds: &[Kind], limit| {
        let found = programs.search(&Query::parse("computer").unwrap(), kinds, limit);
        found
            .programs
            .iter()
            .map(|p| p.key.clone())
            .collect::<Vec<_>>()
    };
    // The certificate, third of any kind, doesn't take Computer
    // Engineering's place.
    expect_that!(
        keys(&[Kind::Major], 3),
        elements_are![
            eq("computer-sciences-ba"),
            eq("computer-sciences-bs"),
            eq("computer-engineering-bs")
        ]
    );
    expect_that!(
        keys(&[Kind::Certificate, Kind::Option], 3),
        elements_are![
            eq("computer-sciences-certificate"),
            eq("computer-engineering-machine-learning-and-data-science-bs-bs")
        ]
    );
}

#[gtest]
fn leads_by_the_first_program_of_the_kinds() {
    let programs = release();
    let query = Query::parse("computer sciences certificate").unwrap();
    expect_that!(programs.search(&query, &[], 3).lead, eq(true));
    let majors = programs.search(&query, &[Kind::Major], 3);
    expect_that!(majors.programs, is_empty());
    expect_that!(majors.lead, eq(false));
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
    let found = programs.search(&Query::parse("bs cs").unwrap(), &[], 3);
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

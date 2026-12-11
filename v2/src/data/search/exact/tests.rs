use googletest::prelude::*;

use super::*;

fn subject_number(query: &str) -> Option<SubjectNumber> {
    SubjectNumber::of(&Query::parse(query).unwrap())
}

/// A course numbered 301 listed under a subject, with an ID naming both.
fn listed(code: &str, abbreviation: &str, name: &str) -> Listed {
    Listed {
        course_id: format!("{code}-301"),
        subject_code: code.to_owned(),
        abbreviation: abbreviation.to_owned(),
        name: name.to_owned(),
    }
}

/// Subjects that list a course numbered 301 in course-db's data, and two
/// made up to test initials and names.
fn listed_301() -> Vec<Listed> {
    vec![
        listed("200", "BIOCHEM", "BIOCHEMISTRY"),
        listed("206", "BIOCORE", "BIOLOGY CORE CURRICULUM"),
        listed("207", "B M E", "BIOMEDICAL ENGINEERING"),
        listed("112", "BSE", "BIOLOGICAL SYSTEMS ENGINEERING"),
        listed("266", "COMP SCI", "COMPUTER SCIENCES"),
        listed("320", "E C E", "ELECTRICAL AND COMPUTER ENGINEERING"),
        listed("224", "CHEM", "CHEMISTRY"),
        listed("758", "BMOLCHEM", "BIOMOLECULAR CHEMISTRY"),
    ]
}

/// The subject codes of the listings `query` names.
fn named_by(query: &str) -> Vec<String> {
    let subject_number = subject_number(query).unwrap();
    named(&subject_number.subject, &listed_301())
        .into_iter()
        .map(|l| l.subject_code.clone())
        .collect()
}

#[gtest]
fn reads_a_subject_then_a_number() {
    expect_that!(
        subject_number("bio 130"),
        some(eq(&SubjectNumber {
            subject: "bio".to_owned(),
            number: "130".to_owned(),
        }))
    );
    expect_that!(
        subject_number("Comp Sci 577"),
        some(eq(&SubjectNumber {
            subject: "compsci".to_owned(),
            number: "577".to_owned(),
        }))
    );
    expect_that!(subject_number("bio130").map(|s| s.number), some(eq("130")));
}

#[gtest]
fn reads_nothing_from_other_queries() {
    // No subject, no number, the number first, two numbers, or a lone letter,
    // which is too many subjects' initials to name one.
    for query in [
        "130",
        "biology",
        "130 bio",
        "bio 130 230",
        "m 222",
        "bio 130 lab",
    ] {
        expect_that!(subject_number(query), none(), "{query}");
    }
}

#[gtest]
fn names_subjects_by_abbreviation_name_or_initials() {
    expect_that!(named_by("chem 301"), elements_are![eq("224")]);
    expect_that!(named_by("comp sci 301"), elements_are![eq("266")]);
    expect_that!(named_by("compsci 301"), elements_are![eq("266")]);
    expect_that!(named_by("cs 301"), elements_are![eq("266")]);
    expect_that!(named_by("ece 301"), elements_are![eq("320")]);
    expect_that!(named_by("biochemistry 301"), elements_are![eq("200")]);
}

#[gtest]
fn names_subjects_whose_abbreviation_starts_with_it_before_names() {
    // "bio" starts BIOCHEM's and BIOCORE's abbreviations, and B M E's and
    // BSE's names, which only count when no abbreviation starts with it.
    expect_that!(named_by("bio 301"), elements_are![eq("200"), eq("206")]);
    expect_that!(named_by("biomed 301"), elements_are![eq("207")]);
    expect_that!(named_by("computer sci 301"), elements_are![eq("266")]);
}

#[gtest]
fn prefers_a_whole_abbreviation_to_one_it_starts() {
    // "chem" is CHEM, though it starts no other abbreviation here; "biochem"
    // is BIOCHEM, not BIOCHEMISTRY's name's start too.
    expect_that!(named_by("chem 301"), elements_are![eq("224")]);
    expect_that!(named_by("biochem 301"), elements_are![eq("200")]);
}

#[gtest]
fn names_none_it_does_not_match() {
    expect_that!(named_by("history 301"), is_empty());
    expect_that!(named_by("engineering 301"), is_empty());
}

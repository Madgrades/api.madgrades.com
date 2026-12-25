use googletest::prelude::*;

use super::*;
use crate::data::testing::database;

/// Every designation in course-db's release of the 2026-27 Guide, with how
/// many courses have it.
const RELEASE: &[(&str, &str, usize)] = &[
    ("Breadth", "Humanities", 619),
    ("Breadth", "Social Science", 608),
    ("Breadth", "Literature", 366),
    ("Breadth", "Biological Science", 271),
    ("Breadth", "Humanities or Social Science", 219),
    ("Breadth", "Physical Science", 211),
    ("Breadth", "Natural Science", 110),
    ("Breadth", "Biological Science or Social Science", 11),
    ("Breadth", "Social Science or Natural Science", 10),
    ("Breadth", "Humanities or Natural Science", 2),
    ("Comm QR", "Communication B", 105),
    ("Comm QR", "Quantitative Reasoning B", 48),
    ("Comm QR", "Communication A", 6),
    ("Comm QR", "Quantitative Reasoning A", 5),
    ("Core GenEd", "Humanities & Arts", 1499),
    ("Core GenEd", "Social & Behavioral Science", 691),
    ("Core GenEd", "Natural Science & Wellness + Lab", 450),
    ("Core GenEd", "Natural Science & Wellness", 373),
    ("Core GenEd", "Civics & Perspectives", 213),
    ("Core GenEd", "Mathematics & Quantitative Reasoning", 152),
    ("Core GenEd", "Communication & Literacy", 150),
    ("Ethnic St", "Ethnic Studies", 217),
    ("Frgn Lang", "5th + semester language", 82),
    ("Frgn Lang", "2nd semester language", 58),
    ("Frgn Lang", "1st semester language", 57),
    ("Frgn Lang", "4th semester language", 50),
    ("Frgn Lang", "3rd semester language", 50),
    (
        "Grad 50%",
        "Counts toward 50% graduate coursework requirement",
        4453,
    ),
    ("Honors", "Honors Only Courses (H)", 191),
    ("Honors", "Accelerated Honors (!)", 36),
    ("Honors", "Honors Optional (%)", 1),
    ("L&S Credit", "L&S Liberal Arts and Science", 3833),
    ("Level", "Intermediate", 1551),
    ("Level", "Advanced", 1500),
    ("Level", "Elementary", 781),
    ("Workplace", "Workplace Experience", 72),
];

/// The release's designations, each with its count of made-up courses.
fn release() -> Designations {
    Designations::new(RELEASE.iter().flat_map(|&(category, value, count)| {
        (0..count).map(move |i| (category.to_owned(), value.to_owned(), format!("course-{i}")))
    }))
}

/// The slugs `query` suggests from the release.
fn suggested(query: &str) -> Vec<String> {
    slugs(&release().suggest(query).designations)
}

fn slugs(designations: &[&Designation]) -> Vec<String> {
    designations.iter().map(|d| d.slug.clone()).collect()
}

#[gtest]
fn slugs_are_stable() {
    // Site URLs name these, so they never change for the same label.
    for (category, value, expected) in [
        (
            "Core GenEd",
            "Social & Behavioral Science",
            "core-gened/social-and-behavioral-science",
        ),
        (
            "L&S Credit",
            "L&S Liberal Arts and Science",
            "l-and-s-credit/l-and-s-liberal-arts-and-science",
        ),
        ("Comm QR", "Communication B", "comm-qr/communication-b"),
        ("Honors", "Honors Optional (%)", "honors/honors-optional"),
        (
            "Core GenEd",
            "Natural Science & Wellness + Lab",
            "core-gened/natural-science-and-wellness-plus-lab",
        ),
        (
            "Frgn Lang",
            "5th + semester language",
            "frgn-lang/5th-plus-semester-language",
        ),
        (
            "Grad 50%",
            "Counts toward 50% graduate coursework requirement",
            "grad-50/counts-toward-50-graduate-coursework-requirement",
        ),
        (
            "Honors",
            "Accelerated Honors (!)",
            "honors/accelerated-honors",
        ),
    ] {
        expect_that!(slug(category, value), eq(expected), "{category}: {value}");
    }
}

#[gtest]
fn slugify_drops_accents_and_trims() {
    expect_that!(slugify("  Études -- Françaises! "), eq("etudes-francaises"));
    expect_that!(slugify("&Arts+"), eq("and-arts-plus"));
    expect_that!(slugify("%"), eq(""));
}

#[gtest]
fn every_release_label_has_its_own_slug_but_or_labels() {
    let designations = release();
    let single: Vec<_> = RELEASE
        .iter()
        .filter(|(_, value, _)| !value.contains(" or "))
        .collect();
    expect_that!(designations.all.len(), eq(single.len()));
    for (category, value, _) in single {
        let named = designations.named(&[slug(category, value)]).unwrap();
        expect_that!(
            named
                .iter()
                .map(|d| (d.category.as_str(), d.value.as_str()))
                .collect::<Vec<_>>(),
            elements_are![eq(&(*category, *value))]
        );
    }
}

/// Each designation's slug and courses, by slug, from `rows` of a category,
/// a value and a course ID.
fn lists(rows: &[(&str, &str, &str)]) -> Vec<(String, String)> {
    let all = Designations::new(
        rows.iter()
            .map(|&(c, v, id)| (c.to_owned(), v.to_owned(), id.to_owned())),
    )
    .all;
    let mut lists: Vec<(String, String)> = all
        .into_iter()
        .map(|d| (d.slug, d.course_ids.join(" ")))
        .collect();
    lists.sort_unstable();
    lists
}

/// [`lists`]' expected value.
fn expected(lists: &[(&str, &str)]) -> Vec<(String, String)> {
    lists
        .iter()
        .map(|&(slug, ids)| (slug.to_owned(), ids.to_owned()))
        .collect()
}

#[gtest]
fn an_or_label_counts_for_each_part_and_is_no_designation() {
    expect_that!(
        lists(&[
            ("Breadth", "Biological Science", "a"),
            ("Breadth", "Social Science", "b"),
            ("Breadth", "Biological Science or Social Science", "c"),
        ]),
        eq(&expected(&[
            ("breadth/biological-science", "a c"),
            ("breadth/social-science", "b c"),
        ]))
    );
}

#[gtest]
fn an_or_label_without_a_list_for_each_part_stays_as_printed() {
    expect_that!(
        lists(&[
            ("Breadth", "Humanities", "a"),
            ("Breadth", "Humanities or Dance", "b"),
        ]),
        eq(&expected(&[
            ("breadth/humanities", "a"),
            ("breadth/humanities-or-dance", "b"),
        ]))
    );
}

#[gtest]
fn an_or_label_s_slug_names_its_parts_each_once() {
    let designations = release();
    let named = designations
        .named(&[
            "breadth/humanities-or-social-science".to_owned(),
            "breadth/humanities".to_owned(),
        ])
        .unwrap();
    expect_that!(
        slugs(&named),
        elements_are![eq("breadth/humanities"), eq("breadth/social-science")]
    );
}

#[gtest]
fn only_natural_science_and_wellness_holds_its_narrower_label() {
    // Literature, Biological and Physical Science are apart from Humanities
    // and Natural Science: only some degrees count one toward the other.
    expect_that!(
        lists(&[
            ("Core GenEd", "Natural Science & Wellness", "a"),
            ("Core GenEd", "Natural Science & Wellness + Lab", "b"),
            ("Breadth", "Natural Science", "c"),
            ("Breadth", "Biological Science", "d"),
            ("Breadth", "Physical Science", "e"),
            ("Breadth", "Humanities", "f"),
            ("Breadth", "Literature", "g"),
        ]),
        eq(&expected(&[
            ("breadth/biological-science", "d"),
            ("breadth/humanities", "f"),
            ("breadth/literature", "g"),
            ("breadth/natural-science", "c"),
            ("breadth/physical-science", "e"),
            ("core-gened/natural-science-and-wellness", "a b"),
            ("core-gened/natural-science-and-wellness-plus-lab", "b"),
        ]))
    );
}

#[gtest]
#[tokio::test]
async fn every_fixture_label_has_its_own_slug() {
    let db = database().await;
    let labels: Vec<(String, String)> =
        sqlx::query_as("SELECT DISTINCT category, value FROM current_course_designation")
            .fetch_all(db.pool())
            .await
            .unwrap();
    let designations = db.designations().await.unwrap();

    expect_that!(designations.all.len(), eq(labels.len()));
    let cs_252 = "cac576c6-784e-3f56-8a53-6000c77c9a70".to_owned();
    let math = designations
        .named(&["core-gened/mathematics-and-quantitative-reasoning".to_owned()])
        .unwrap();
    expect_that!(math[0].course_count(), eq(5));
    expect_that!(&*math[0].course_ids, contains(eq(&cs_252)));
}

#[gtest]
fn labels_that_slug_alike_are_one_designation() {
    let designations = Designations::new([
        (
            "Honors".to_owned(),
            "Honors Optional (%)".to_owned(),
            "a".to_owned(),
        ),
        (
            "Honors".to_owned(),
            "Honors Optional".to_owned(),
            "b".to_owned(),
        ),
    ]);

    expect_that!(designations.all.len(), eq(1));
    expect_that!(designations.all[0].value, eq("Honors Optional"));
    expect_that!(
        &*designations.all[0].course_ids,
        elements_are![eq("a"), eq("b")]
    );
}

#[gtest]
fn an_unknown_slug_is_left_out_beside_known_ones() {
    let designations = release();
    let named = designations
        .named(&[
            "core-gened/basket-weaving".to_owned(),
            "breadth/literature".to_owned(),
        ])
        .unwrap();
    expect_that!(slugs(&named), elements_are![eq("breadth/literature")]);
    expect_that!(designations.named(&[]), ok(is_empty()));
}

#[gtest]
fn unknown_slugs_alone_are_an_invalid_argument() {
    expect_that!(
        release().named(&["core-gened/basket-weaving".to_owned()]),
        err(matches_pattern!(Error::InvalidArgument(
            contains_substring("core-gened/basket-weaving")
        )))
    );
}

#[gtest]
fn names_each_slug_once_in_order() {
    let designations = release();
    let named = designations
        .named(&[
            "level/advanced".to_owned(),
            "comm-qr/communication-b".to_owned(),
            "level/advanced".to_owned(),
        ])
        .unwrap();

    expect_that!(
        named.iter().map(|d| d.slug.clone()).collect::<Vec<_>>(),
        elements_are![eq("level/advanced"), eq("comm-qr/communication-b")]
    );
}

/// Made-up designations: Level: Advanced on a, b and c, Level: Elementary
/// on e, Breadth: Humanities on b, c and d, and Breadth: Literature on e.
fn matching_release() -> Designations {
    Designations::new(
        [
            ("Level", "Advanced", "a"),
            ("Level", "Advanced", "b"),
            ("Level", "Advanced", "c"),
            ("Level", "Elementary", "e"),
            ("Breadth", "Humanities", "b"),
            ("Breadth", "Humanities", "c"),
            ("Breadth", "Humanities", "d"),
            ("Breadth", "Literature", "e"),
        ]
        .map(|(c, v, id)| (c.to_owned(), v.to_owned(), id.to_owned())),
    )
}

/// The IDs of the courses `slugs` keep, as the JSON array the queries bind.
fn matching(slugs: &[&str]) -> Option<String> {
    let designations = matching_release();
    let slugs: Vec<String> = slugs.iter().map(|&slug| slug.to_owned()).collect();
    let named = designations.named(&slugs).unwrap();
    courses_matching(&named).map(|courses| courses.ids_json().to_owned())
}

#[gtest]
fn courses_matching_one_designation_has_its_courses() {
    expect_that!(matching(&["level/advanced"]), some(eq(r#"["a","b","c"]"#)));
    expect_that!(courses_matching(&[]), none());
}

#[gtest]
fn courses_matching_intersects_categories() {
    expect_that!(
        matching(&["level/advanced", "breadth/humanities"]),
        some(eq(r#"["b","c"]"#))
    );
}

#[gtest]
fn courses_matching_joins_one_category_s_designations() {
    expect_that!(
        matching(&["breadth/humanities", "breadth/literature"]),
        some(eq(r#"["b","c","d","e"]"#))
    );
}

#[gtest]
fn courses_matching_joins_within_and_intersects_across() {
    // (Advanced or Elementary) and (Humanities or Literature).
    expect_that!(
        matching(&[
            "level/advanced",
            "breadth/literature",
            "level/elementary",
            "breadth/humanities",
        ]),
        some(eq(r#"["b","c","e"]"#))
    );
    // Advanced and (Humanities or Literature): e is Elementary.
    expect_that!(
        matching(&["level/advanced", "breadth/literature", "breadth/humanities"]),
        some(eq(r#"["b","c"]"#))
    );
}

/// Every Core GenEd slug, the most courses first.
const CORE_GENED: &[&str] = &[
    "core-gened/humanities-and-arts",
    "core-gened/social-and-behavioral-science",
    "core-gened/natural-science-and-wellness",
    "core-gened/natural-science-and-wellness-plus-lab",
    "core-gened/civics-and-perspectives",
    "core-gened/mathematics-and-quantitative-reasoning",
    "core-gened/communication-and-literacy",
];
const COMM_B: &[&str] = &["comm-qr/communication-b"];
const QR: &[&str] = &[
    "comm-qr/quantitative-reasoning-a",
    "comm-qr/quantitative-reasoning-b",
];
const LANGUAGES: &[&str] = &[
    "frgn-lang/1st-semester-language",
    "frgn-lang/2nd-semester-language",
    "frgn-lang/3rd-semester-language",
    "frgn-lang/4th-semester-language",
    "frgn-lang/5th-plus-semester-language",
];
const ETHNIC: &[&str] = &["ethnic-st/ethnic-studies"];
const LEVELS_IN_ORDER: &[&str] = &["level/elementary", "level/intermediate", "level/advanced"];

#[gtest]
fn names_a_list_outright() {
    // What students type for a list, which then come before the courses.
    for (query, expected) in [
        ("comm b", COMM_B),
        ("commb", COMM_B),
        ("easy comm b", COMM_B),
        ("comm b courses", COMM_B),
        ("communication part b", COMM_B),
        ("qr a", &QR[..1]),
        ("qrb", &QR[1..]),
        ("qr", QR),
        (
            "comm",
            &[
                "core-gened/communication-and-literacy",
                "comm-qr/communication-b",
                "comm-qr/communication-a",
            ],
        ),
        ("ethnic studies requirement", ETHNIC),
        ("esr", ETHNIC),
        ("gen ed", CORE_GENED),
        ("easy gen eds", CORE_GENED),
        ("general education requirements", CORE_GENED),
        (
            "breadth requirement",
            &[
                "breadth/humanities",
                "breadth/social-science",
                "breadth/literature",
                "breadth/biological-science",
                "breadth/physical-science",
                "breadth/natural-science",
            ],
        ),
        ("foreign languages", LANGUAGES),
        ("third semester language", &LANGUAGES[2..3]),
        ("level", LEVELS_IN_ORDER),
        (
            "humanities",
            &["core-gened/humanities-and-arts", "breadth/humanities"],
        ),
        ("biological sciences", &["breadth/biological-science"]),
        (
            "social science",
            &[
                "core-gened/social-and-behavioral-science",
                "breadth/social-science",
            ],
        ),
        ("social science breadth", &["breadth/social-science"]),
        (
            "ls credit",
            &["l-and-s-credit/l-and-s-liberal-arts-and-science"],
        ),
        ("l&s", &["l-and-s-credit/l-and-s-liberal-arts-and-science"]),
        // As a course page prints it: an "or" label names its parts.
        (
            "Humanities or Social Science",
            &["breadth/humanities", "breadth/social-science"],
        ),
    ] {
        let designations = release();
        let found = designations.suggest(query);
        expect_that!(slugs(&found.designations), eq(expected), "{query:?}");
        expect_that!(found.lead, eq(true), "{query:?}");
    }
}

#[gtest]
fn suggests_a_list_after_courses_when_the_words_only_start_its_name() {
    for (query, expected) in [
        ("elementary", &LEVELS_IN_ORDER[..1]),
        ("com b", COMM_B),
        ("gen ed soc", &CORE_GENED[1..2]),
        ("GenEd Humanit", &CORE_GENED[..1]),
        (
            "social",
            &[
                "core-gened/social-and-behavioral-science",
                "breadth/social-science",
            ],
        ),
        (
            "quantitative",
            &[
                "core-gened/mathematics-and-quantitative-reasoning",
                "comm-qr/quantitative-reasoning-b",
                "comm-qr/quantitative-reasoning-a",
            ],
        ),
    ] {
        let designations = release();
        let found = designations.suggest(query);
        expect_that!(slugs(&found.designations), eq(expected), "{query:?}");
        expect_that!(found.lead, eq(false), "{query:?}");
    }
}

#[gtest]
fn suggests_3_lists_without_a_lead() {
    // 5 values have a word starting with "sci" beside L&S's.
    let designations = release();
    let found = designations.suggest("sci");
    expect_that!(found.designations, len(eq(OTHER_LIMIT)));
    expect_that!(found.lead, eq(false));
}

#[gtest]
fn filler_words_match_only_whole() {
    // Grad 50%'s "Counts toward 50% graduate coursework requirement".
    expect_that!(suggested("course"), is_empty());
    expect_that!(
        suggested("coursework"),
        elements_are![eq(
            "grad-50/counts-toward-50-graduate-coursework-requirement"
        )]
    );
}

#[gtest]
fn suggests_nothing_for_a_course_search() {
    for query in [
        "comp sci 577",
        "course",
        "count",
        "require",
        "calculus",
        "intro to psychology",
        // A later word of General Education and L&S Credit alone.
        "education",
        "credit",
        "",
        "co",
    ] {
        expect_that!(suggested(query), is_empty(), "{query:?}");
    }
}

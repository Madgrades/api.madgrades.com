use super::*;

fn titles() -> Titles {
    Titles::new([
        (
            "gws103".to_owned(),
            "Gender, Women, Bodies, and Health".to_owned(),
        ),
        ("cs760".to_owned(), "Machine Learning".to_owned()),
        (
            "phys361".to_owned(),
            "Machine Learning in Physics".to_owned(),
        ),
        ("bio".to_owned(), "(Bio)chemistry".to_owned()),
        ("fr".to_owned(), "Écrire".to_owned()),
    ])
}

#[test]
fn finds_a_course_titled_as_the_words_whatever_the_case_and_punctuation() {
    assert_eq!(
        titles().exact_title("gender women bodies and health"),
        Some("(course.course_id IN ('gws103'))".to_owned())
    );
    assert_eq!(
        titles().exact_title("machine learning"),
        Some("(course.course_id IN ('cs760'))".to_owned())
    );
}

#[test]
fn is_none_when_no_course_has_the_title() {
    assert_eq!(titles().exact_title("machine"), None);
}

#[test]
fn needs_the_title_to_start_with_the_first_word_as_like_does() {
    // The title's letters are the words', but it starts with "(".
    assert_eq!(titles().exact_title("bio chemistry"), None);
}

#[test]
fn folds_only_ascii_letters_as_sqlite_does() {
    assert_eq!(titles().exact_title("écrire"), None);
}

#[test]
fn finds_every_course_with_the_title() {
    let titles = Titles::new([
        ("a".to_owned(), "Independent Study".to_owned()),
        ("b".to_owned(), "Independent study".to_owned()),
        ("c".to_owned(), "Independent Studies".to_owned()),
    ]);
    assert_eq!(
        titles.exact_title("independent study"),
        Some("(course.course_id IN ('a', 'b'))".to_owned())
    );
}

#[test]
fn matches_letters_beyond_ascii_as_typed() {
    let titles = Titles::new([("fr".to_owned(), "écrire".to_owned())]);
    assert_eq!(
        titles.exact_title("écrire"),
        Some("(course.course_id IN ('fr'))".to_owned())
    );
}

#[test]
fn needs_a_title_at_least_as_long_as_the_first_word() {
    assert!(!starts_with("Art", "artist"));
    assert!(starts_with("ART history", "art"));
}

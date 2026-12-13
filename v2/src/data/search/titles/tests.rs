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

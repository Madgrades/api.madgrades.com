//! Checks that nothing links a Guide PDF by its own URL. The Guide replaced
//! `https://guide.wisc.edu/pdf/courses.pdf` and `undergrad.pdf` with each
//! edition and no longer serves them, and the archive's manifest records
//! only the folder they were published in, `https://guide.wisc.edu/pdf/`.
//! A PDF is cited by its archived copy instead.

use std::path::{Path, PathBuf};

const FOLDER: &str = "guide.wisc.edu/pdf/";

/// Folders that hold no code or docs: build output and local data.
const SKIPPED: &[&str] = &["target", "data", ".git", "node_modules"];

/// Every file under `dir`, but in [`SKIPPED`] folders.
fn files(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if !SKIPPED.contains(&name) {
                files(&path, found);
            }
        } else {
            found.push(path);
        }
    }
}

/// Each place in `text` that names more than the folder: anything but a
/// quote, a backtick, a closing bracket or white space after it, such as a
/// file's name, a `{file}` placeholder or an escape.
fn past_the_folder(text: &str) -> Vec<String> {
    text.match_indices(FOLDER)
        .filter_map(|(at, _)| {
            let rest = &text[at + FOLDER.len()..];
            match rest.chars().next() {
                None => None,
                Some(c) if c.is_whitespace() || "\"'`)]>".contains(c) => None,
                Some(_) => Some(format!(
                    "{FOLDER}{}",
                    rest.chars().take(30).collect::<String>()
                )),
            }
        })
        .collect()
}

#[test]
fn links_no_guide_pdf_by_its_own_url() {
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = Vec::new();
    files(crate_root, &mut paths);
    // The repository's own docs sit beside the crate.
    let docs = crate_root.join("../docs");
    if docs.is_dir() {
        files(&docs, &mut paths);
    }
    let mut found = Vec::new();
    // This file names the dead URLs to test the check.
    for path in paths
        .into_iter()
        .filter(|p| !p.ends_with("tests/it/guide_links.rs"))
    {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        found.extend(
            past_the_folder(&text)
                .into_iter()
                .map(|url| format!("{}: {url}", path.display())),
        );
    }
    assert!(
        found.is_empty(),
        "link the archived copy instead: {found:#?}"
    );
}

#[test]
fn finds_a_file_or_a_placeholder_past_the_folder() {
    assert_eq!(
        past_the_folder(r#"url "https://guide.wisc.edu/pdf/" then {}"#),
        Vec::<String>::new()
    );
    assert_eq!(
        past_the_folder("https://guide.wisc.edu/pdf/courses.pdf"),
        vec!["guide.wisc.edu/pdf/courses.pdf"]
    );
    assert_eq!(
        past_the_folder(r#"format!("https://guide.wisc.edu/pdf/{file}")"#),
        vec![r#"guide.wisc.edu/pdf/{file}")"#]
    );
}

//! Tests the account's pages: the profile at `/account`, the tokens at
//! `/account/tokens` and their forms, signed in through the stand-in for
//! GitHub.

use axum::http::{StatusCode, header};

use crate::support::{
    browser::{Browser, Page, SESSION, api_status, config, location, sign_in},
    github::MockGitHub,
};

/// A browser signed in as Bucky, and the stand-in it signed in through.
async fn signed_in() -> (Browser, MockGitHub) {
    let mock = MockGitHub::default();
    let mut browser = Browser::new(&config(Some(mock.start().await))).await;
    let page = sign_in(&mut browser, &mock).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(location(&page), "/account");
    (browser, mock)
}

/// The token value a page shows once, if any.
fn shown_token(page: &Page) -> Option<String> {
    let start = page.body.find(r#"aria-label="Your new API token">"#)? + 32;
    let end = start + page.body[start..].find('<')?;
    Some(page.body[start..end].to_owned())
}

/// The ID of the token named `name` on a tokens page, from its forms.
fn token_id(page: &Page, name: &str) -> String {
    let row = page
        .body
        .find(&format!(r#"<td class="name"><strong>{name}</strong>"#))
        .unwrap();
    let start = row + page.body[row..].find("/account/tokens/").unwrap() + 16;
    let end = start + page.body[start..].find('/').unwrap();
    page.body[start..end].to_owned()
}

async fn make(browser: &mut Browser, csrf: &str, name: &str) -> Page {
    browser
        .post_form("/account/tokens", &[("csrf", csrf), ("name", name)])
        .await
}

#[tokio::test]
async fn signed_out_pages_send_the_browser_to_sign_in() {
    let mock = MockGitHub::default();
    let mut browser = Browser::new(&config(Some(mock.start().await))).await;
    for uri in ["/account", "/account/tokens"] {
        let page = browser.get(uri).await;
        assert_eq!(page.status, StatusCode::SEE_OTHER, "{uri}");
        assert_eq!(location(&page), "/auth/github", "{uri}");
    }
}

#[tokio::test]
async fn shows_the_profile_from_github() {
    let (mut browser, _mock) = signed_in().await;
    let page = browser.get("/account").await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.headers[header::CACHE_CONTROL], "no-store");
    let csp = page.headers[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(
        csp.contains("img-src https://avatars.githubusercontent.com;"),
        "{csp}"
    );
    // The Copy button's script is a file this server serves, so no inline
    // script can run.
    assert!(csp.contains("script-src 'self';"), "{csp}");
    for text in [
        r#"src="https://avatars.githubusercontent.com/u/1234?s=128""#,
        r#"href="https://github.com/bucky""#,
        "Bucky Badger",
        "bucky@wisc.edu",
        "Member since",
        "Up to 1,000 calls at once, then 20 a second (72,000 an hour).",
        "comes from GitHub and refreshes each time you sign in",
        r#"action="/auth/sign-out""#,
        // The header's menu, under the avatar and login, has the account's
        // pages and signing out.
        r#"<details class="menu">"#,
        r#"<a href="/account">Profile</a>"#,
        r#"<a href="/account/tokens">Tokens</a>"#,
    ] {
        assert!(page.body.contains(text), "{text}: {}", page.body);
    }
    assert!(!page.body.contains("Sign in with GitHub"));

    // The tokens tab has the same profile header, and the docs the same
    // site header, since every page extends one layout.
    let tokens = browser.get("/account/tokens").await;
    let docs = browser.get("/docs").await;
    for (path, page) in [("/account/tokens", &tokens), ("/docs", &docs)] {
        assert_eq!(page.status, StatusCode::OK, "{path}");
        assert!(
            page.body.contains(r#"<details class="menu">"#),
            "{path}: {}",
            page.body
        );
    }
    // The account menu sits in the main nav, so the phone header's Menu
    // button reaches it too.
    let nav = docs.body.find(r#"<nav id="main-nav""#).unwrap();
    let menu = docs.body.find(r#"<details class="menu">"#).unwrap();
    let nav_end = nav + docs.body[nav..].find("</nav>").unwrap();
    assert!(nav < menu && menu < nav_end, "{}", docs.body);
    assert!(tokens.body.contains("Bucky Badger"), "{}", tokens.body);
    assert!(
        tokens
            .body
            .contains(r#"<h2 id="data">Data and terms of use</h2>"#)
    );
    assert!(tokens.body.contains(r#"href="https://github.com/bucky""#));
    let script = browser.get("/account/copy.js").await;
    assert_eq!(script.status, StatusCode::OK);
    assert_eq!(
        script.headers[header::CONTENT_TYPE],
        "text/javascript; charset=utf-8"
    );

    // Signing out ends the session.
    let csrf = Browser::csrf(&page);
    let page = browser.post("/auth/sign-out", &csrf).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert!(!browser.cookies.contains_key(SESSION));
    assert_eq!(browser.get("/account").await.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn makes_regenerates_and_deletes_tokens() {
    let (mut browser, _mock) = signed_in().await;
    let page = browser.get("/account/tokens").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("You don't have any tokens yet."));
    let csrf = Browser::csrf(&page);

    // A name is required.
    let page = make(&mut browser, &csrf, "   ").await;
    assert_eq!(page.status, StatusCode::BAD_REQUEST);
    assert!(page.body.contains("Give the token a name"));
    assert_eq!(shown_token(&page), None);
    let page = make(&mut browser, &csrf, &"x".repeat(61)).await;
    assert_eq!(page.status, StatusCode::BAD_REQUEST);
    assert!(page.body.contains("at most 60 characters"));

    let page = make(&mut browser, &csrf, "  Course planner ").await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.headers[header::CACHE_CONTROL], "no-store");
    assert!(page.body.contains("Copy it now; it won't be shown again"));
    assert!(page.body.contains(r#"data-copy="new-token""#));
    let planner = shown_token(&page).unwrap();
    assert!(planner.starts_with("mg_"));
    assert_eq!(api_status(&mut browser, Some(&planner)).await, "3");
    let hint = format!("mg_…{}", &planner[planner.len() - 4..]);
    assert!(page.body.contains(&hint));
    assert!(
        page.body
            .contains(r#"<td class="name"><strong>Course planner</strong>"#)
    );

    // It's shown once: the list has its hint, never its value.
    let page = browser.get("/account/tokens").await;
    assert!(!page.body.contains(&planner));
    assert!(page.body.contains(&hint));
    assert!(
        page.body
            .contains(r#"<td class="date" data-label="Last used">never</td>"#)
    );
    // Its last use shows once it's written.
    browser.state.accounts().flush_last_used().await.unwrap();
    let page = browser.get("/account/tokens").await;
    assert!(
        !page
            .body
            .contains(r#"<td class="date" data-label="Last used">never</td>"#)
    );

    let page = make(&mut browser, &csrf, "Notebook").await;
    let notebook = shown_token(&page).unwrap();
    assert_ne!(notebook, planner);
    assert_eq!(api_status(&mut browser, Some(&planner)).await, "3");
    assert_eq!(api_status(&mut browser, Some(&notebook)).await, "3");

    // Regenerating keeps the token's name, and the old value stops working.
    let id = token_id(&page, "Course planner");
    let page = browser
        .post(&format!("/account/tokens/{id}/regenerate"), &csrf)
        .await;
    assert_eq!(page.status, StatusCode::OK);
    let regenerated = shown_token(&page).unwrap();
    assert_ne!(regenerated, planner);
    assert!(page.body.contains("Its old value has stopped working."));
    assert_eq!(token_id(&page, "Course planner"), id);
    assert_eq!(api_status(&mut browser, Some(&planner)).await, "16");
    assert_eq!(api_status(&mut browser, Some(&regenerated)).await, "3");
    assert_eq!(api_status(&mut browser, Some(&notebook)).await, "3");

    let page = browser
        .post(&format!("/account/tokens/{id}/delete"), &csrf)
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Deleted “Course planner”."));
    assert!(
        !page
            .body
            .contains(r#"<td class="name"><strong>Course planner</strong>"#)
    );
    assert_eq!(shown_token(&page), None);
    assert_eq!(api_status(&mut browser, Some(&regenerated)).await, "16");
    assert_eq!(api_status(&mut browser, Some(&notebook)).await, "3");

    // It's gone, and so is an ID that was never one.
    for uri in [
        format!("/account/tokens/{id}/delete"),
        format!("/account/tokens/{id}/regenerate"),
        "/account/tokens/not-an-id/delete".to_owned(),
    ] {
        let page = browser.post(&uri, &csrf).await;
        assert_eq!(page.status, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn an_account_has_at_most_3_tokens() {
    let (mut browser, _mock) = signed_in().await;
    let csrf = Browser::csrf(&browser.get("/account/tokens").await);
    for n in 0..3 {
        let page = make(&mut browser, &csrf, &format!("App {n}")).await;
        assert_eq!(page.status, StatusCode::OK);
    }
    let page = browser.get("/account/tokens").await;
    assert!(page.body.contains("the most an account can have"));
    assert!(!page.body.contains(r#"action="/account/tokens">"#));
    let page = make(&mut browser, &csrf, "One too many").await;
    assert_eq!(page.status, StatusCode::CONFLICT);
    assert!(page.body.contains("Delete one to make another."));
    assert_eq!(shown_token(&page), None);
}

#[tokio::test]
async fn every_form_needs_the_sessions_csrf_token() {
    let (mut browser, _mock) = signed_in().await;
    let csrf = Browser::csrf(&browser.get("/account/tokens").await);
    let page = make(&mut browser, &csrf, "App").await;
    let token = shown_token(&page).unwrap();
    let id = token_id(&page, "App");

    let forms = [
        "/account/tokens".to_owned(),
        format!("/account/tokens/{id}/regenerate"),
        format!("/account/tokens/{id}/delete"),
        "/auth/sign-out".to_owned(),
    ];
    for uri in &forms {
        for forged in [None, Some(""), Some("forged")] {
            let fields: Vec<_> = forged
                .map(|csrf| ("csrf", csrf))
                .into_iter()
                .chain([("name", "Forged")])
                .collect();
            let page = browser.post_form(uri, &fields).await;
            assert_eq!(page.status, StatusCode::FORBIDDEN, "{uri} {forged:?}");
            assert!(page.body.contains("That form expired"));
            assert_eq!(shown_token(&page), None);
        }
    }
    // None of them did anything.
    assert_eq!(api_status(&mut browser, Some(&token)).await, "3");
    let page = browser.get("/account/tokens").await;
    assert!(!page.body.contains("Forged"));

    // Signed out, the same forms with the old token do nothing.
    browser.post("/auth/sign-out", &csrf).await;
    assert_eq!(
        make(&mut browser, &csrf, "App").await.status,
        StatusCode::FORBIDDEN
    );
    for uri in &forms {
        let page = browser.post(uri, &csrf).await;
        assert_eq!(page.status, StatusCode::FORBIDDEN, "{uri}");
    }
    assert_eq!(api_status(&mut browser, Some(&token)).await, "3");
}

#[tokio::test]
async fn one_account_cant_touch_anothers_tokens() {
    let (mut bucky, mock) = signed_in().await;
    let csrf = Browser::csrf(&bucky.get("/account/tokens").await);
    let page = make(&mut bucky, &csrf, "Bucky's").await;
    let token = shown_token(&page).unwrap();
    let id = token_id(&page, "Bucky&#39;s");

    mock.sign_in_as(5678, "ada");
    let mut ada = Browser::with_state(bucky.state.clone());
    let page = sign_in(&mut ada, &mock).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    let page = ada.get("/account/tokens").await;
    assert!(page.body.contains("You don't have any tokens yet."));
    assert!(!page.body.contains(&id));
    let ada_csrf = Browser::csrf(&page);

    for action in ["regenerate", "delete"] {
        let page = ada
            .post(&format!("/account/tokens/{id}/{action}"), &ada_csrf)
            .await;
        assert_eq!(page.status, StatusCode::NOT_FOUND, "{action}");
        assert!(page.body.contains("That token doesn"), "{action}");
        assert_eq!(shown_token(&page), None);
    }
    assert_eq!(api_status(&mut bucky, Some(&token)).await, "3");
    let page = bucky.get("/account/tokens").await;
    assert_eq!(token_id(&page, "Bucky&#39;s"), id);
}

//! Tests importing v1's accounts, and that their v1 tokens work.

use axum::{
    body::Body,
    http::{Request, header},
};
use madgrades_api::{
    AppState, Config,
    accounts::{
        AccountId, ApiToken, GitHubUser, Kind, Token, TokenSource,
        v1::{self, Summary},
    },
};
use tower::ServiceExt;

async fn state() -> AppState {
    let config = Config {
        api_db: ":memory:".into(),
        ..Config::default()
    };
    AppState::new(&config).await.unwrap()
}

/// A token in v1's form: 32 random lowercase hex digits.
fn v1_token() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).unwrap();
    bytes
        .iter()
        .fold(String::new(), |hex, byte| hex + &format!("{byte:02x}"))
}

/// An export of v1's `users`, as `SELECT ... INTO OUTFILE` writes it.
fn users_csv(tokens: &[&str; 4]) -> String {
    format!(
        "\"1\",\"Ada\",\"ada@example.com\",\"2017-09-01 12:34:56\",\"{}\"\n\
         \"2\",\\N,\\N,\"2018-02-03 04:05:06\",\\N\n\
         \"3\",\"No GitHub\",\"none@example.com\",\"2018-03-04 05:06:07\",\"{}\"\n\
         \"4\",\"Odd token\",\\N,\"2018-04-05 06:07:08\",\"{}\"\n\
         \"5\",\"Same GitHub\",\\N,\"2018-05-06 07:08:09\",\"{}\"\n",
        tokens[0], tokens[1], tokens[2], tokens[3]
    )
}

/// An export of v1's `identities`. User 3 has only another provider, and
/// user 5 the same GitHub user as user 1.
const IDENTITIES_CSV: &str = "\"1\",\"github\",\"9000001\"\n\
                              \"2\",\"github\",\"9000002\"\n\
                              \"3\",\"google\",\"x\"\n\
                              \"4\",\"github\",\"9000004\"\n\
                              \"5\",\"github\",\"9000001\"\n\
                              \"6\",\"github\",\"not-a-number\"\n";

async fn import(state: &AppState, tokens: &[&str; 4]) -> Summary {
    let users = v1::read_users(users_csv(tokens).as_bytes()).unwrap();
    let identities = v1::read_identities(IDENTITIES_CSV.as_bytes()).unwrap();
    v1::import(state.accounts().db(), users, identities)
        .await
        .unwrap()
}

async fn account_count(state: &AppState) -> i64 {
    sqlx::query_scalar!(r#"SELECT count(*) AS "n!: i64" FROM accounts"#)
        .fetch_one(state.accounts().db().pool())
        .await
        .unwrap()
}

/// An account's tokens.
async fn tokens_of(state: &AppState, id: AccountId) -> Vec<ApiToken> {
    state.accounts().tokens(id).await.unwrap()
}

/// Whether a gRPC call with `token` gets past the token check.
async fn works(state: &AppState, token: &str) -> bool {
    let request = Request::post("/madgrades.v2.CourseService/SearchCourses")
        .header(header::CONTENT_TYPE, "application/grpc")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let response = madgrades_api::app(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    !response.headers().contains_key("grpc-status")
}

#[tokio::test]
async fn imports_github_users_and_their_tokens() {
    let state = state().await;
    let ada = v1_token();
    let tokens = [ada.as_str(), &v1_token(), "NOT-A-V1-TOKEN", &v1_token()];
    let summary = import(&state, &tokens).await;
    assert_eq!(
        summary,
        Summary {
            created: 3,
            updated: 0,
            kept_v2_tokens: 0,
            without_github: 1,
            duplicate_github_ids: 1,
            without_token: 1,
            invalid_tokens: 1,
        }
    );
    // Users 1, 2 and 4.
    assert_eq!(account_count(&state).await, 3);

    // v1's token works as is, without the `mg_` prefix.
    assert!(works(&state, &ada).await);
    let caller = state.accounts().authenticate(&ada).await.unwrap().unwrap();
    assert_eq!(caller.kind, Kind::Personal);
    for token in &tokens[1..] {
        assert!(!works(&state, token).await, "{token}");
    }
    assert!(!works(&state, &ada.to_uppercase()).await);

    // It's the account Ada gets when she signs in to v2.
    let id = state
        .accounts()
        .upsert(GitHubUser {
            id: 9_000_001,
            login: "ada".to_owned(),
            name: Some("Ada L.".to_owned()),
            email: None,
        })
        .await
        .unwrap();
    assert_eq!(id, caller.account);
    let account = state.accounts().get(id).await.unwrap().unwrap();
    assert_eq!(account.created_at.to_string(), "2017-09-01T12:34:56Z");
    assert_eq!(account.name.as_deref(), Some("Ada L."));

    // Her token is in `api_tokens`, named for where it came from.
    let imported = tokens_of(&state, id).await;
    assert_eq!(imported.len(), 1);
    let token = &imported[0];
    assert_eq!(token.name, "Imported from v1");
    assert_eq!(token.source, TokenSource::V1);
    assert_eq!(token.hint.as_deref(), Some(&ada[28..]));
    assert_eq!(token.created_at.to_string(), "2017-09-01T12:34:56Z");
    assert_eq!(token.last_used_at, None);
    assert_eq!(
        token.hint_text(),
        format!("…{}, imported from v1", &ada[28..])
    );
}

#[tokio::test]
async fn reruns_update_rather_than_duplicate() {
    let state = state().await;
    let old = v1_token();
    let other = v1_token();
    import(&state, &[&old, &other, &other, &other]).await;
    assert_eq!(account_count(&state).await, 3);

    // Ada made a new token on v1 since.
    let new = v1_token();
    let summary = import(&state, &[&new, &other, &other, &other]).await;
    assert_eq!(summary.created, 0);
    assert_eq!(summary.updated, 3);
    assert_eq!(summary.kept_v2_tokens, 0);
    assert_eq!(account_count(&state).await, 3);
    assert!(works(&state, &new).await);
    assert!(!works(&state, &old).await);
    // The token was updated in place, not added.
    let caller = state.accounts().authenticate(&new).await.unwrap().unwrap();
    let ada = tokens_of(&state, caller.account).await;
    assert_eq!(ada.len(), 1);
    assert_eq!(ada[0].hint.as_deref(), Some(&new[28..]));

    // And a token v1 no longer has is deleted.
    let summary = import(&state, &["", &other, &other, &other]).await;
    // Ada's, and user 2's, who never had one.
    assert_eq!(summary.without_token, 2);
    assert!(!works(&state, &new).await);
    assert_eq!(tokens_of(&state, caller.account).await, []);
}

#[tokio::test]
async fn keeps_tokens_made_on_v2_and_names_from_github() {
    let state = state().await;
    let ada = v1_token();
    let other = v1_token();
    import(&state, &[&ada, &other, &other, &other]).await;

    // Ada signs in to v2 and makes a new token.
    let id = state
        .accounts()
        .upsert(GitHubUser {
            id: 9_000_001,
            login: "ada".to_owned(),
            name: Some("Ada L.".to_owned()),
            email: Some("ada@example.org".to_owned()),
        })
        .await
        .unwrap();
    // She regenerates her v1 token, so its value is made on v2.
    let imported = tokens_of(&state, id).await[0].id;
    let v2_token = Token::generate().unwrap();
    assert!(
        state
            .accounts()
            .regenerate_token(id, imported, &v2_token)
            .await
            .unwrap()
    );
    assert!(!works(&state, &ada).await);

    // The import doesn't bring the old value back.
    let summary = import(&state, &[&ada, &other, &other, &other]).await;
    assert_eq!(summary.kept_v2_tokens, 1);
    assert_eq!(summary.updated, 3);
    assert!(works(&state, v2_token.as_str()).await);
    assert!(!works(&state, &ada).await);
    let after = tokens_of(&state, id).await;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].id, imported);
    assert_eq!(after[0].name, "Imported from v1");
    assert_eq!(after[0].source, TokenSource::V2);
    let account = state.accounts().get(id).await.unwrap().unwrap();
    assert_eq!(account.name.as_deref(), Some("Ada L."));
    assert_eq!(account.email.as_deref(), Some("ada@example.org"));
}

#[tokio::test]
async fn imported_accounts_are_not_signed_in_until_their_owner_does() {
    let state = state().await;
    let ada = v1_token();
    import(&state, &[&ada, &v1_token(), "x", "y"]).await;
    let caller = state.accounts().authenticate(&ada).await.unwrap().unwrap();
    // It has no GitHub login yet, so there's no page to show for it.
    assert_eq!(state.accounts().get(caller.account).await.unwrap(), None);
}

#[test]
fn summarizes_an_import() {
    let summary = Summary {
        created: 1,
        updated: 2,
        kept_v2_tokens: 3,
        without_github: 4,
        duplicate_github_ids: 5,
        without_token: 6,
        invalid_tokens: 7,
    };
    assert_eq!(
        summary.to_string(),
        "Created 1 accounts and updated 2.\n\
         Kept 3 tokens made on v2.\n\
         Skipped 4 users without a GitHub identity, and 5 whose GitHub user ID an earlier \
         user has.\n\
         Imported 6 users without a token, since they had none, and 7 since theirs isn't a \
         v1 token."
    );
}
